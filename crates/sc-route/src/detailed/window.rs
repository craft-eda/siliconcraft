//! Routing one window: the nets in the order of Dr. CU (small first), one tree growth per piece
//! of a net on the shared window graph, with the costs of section IV-A and the minimum-area states
//! of section IV-B of Dr. CU (G. Chen, C.-W. Pui, H. Li, E. F. Y. Young, IEEE TCAD 2020, doi
//! 10.1109/TCAD.2019.2927542).
//!
//! **Costs.** A wire step costs its length, in units of 1/16 of the smallest track pitch, the
//! length again times `outside_guide` where its far end is outside the guide of the net on that
//! layer, and a fixed price when it is marked by another owner: `short_cost` or `spacing_cost`.
//! A via costs `via_cost` plus the same prices of its site. The search never leaves the box of
//! the piece and the window.
//!
//! **Minimum area.** Dr. CU searches over paths with a lower and an upper cost. Here the same
//! choice is one more index on the node: on a layer with a minimum area each node has up to seven
//! states, the length of wire since the last via in steps of `need / states`, so the search stays
//! a shortest path on a larger graph and the kernel stays the same. Leaving a layer by a via from
//! a state short of `need` costs the wire that the missing length takes, or `min_area_cost` when
//! the track has no room for it. What the states round is settled by the exact area of the
//! polygons after the window, which extends a wire end (`fix_min_area`).
//!
//! **Memory.** The graph and the marks of the window, 20 bytes per search state and 8 per node, on
//! the task. No array is sized by the design.

#![allow(
    clippy::many_single_char_names,
    clippy::items_after_statements,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the notation of the graph: layers, lines, coordinates, states; indexes below 2^31 inside one window; costs below 2^63"
)]

use sc_core::geom::{Point, Rect};
use std::sync::Arc;

use sc_drc::{Class, Engine, Owner, Rule, Scope, Shape, Store};

use super::counters::Counters;
use super::graph::{
    CLS_DOWN, CLS_HI, CLS_LO, CLS_START, CLS_UP, EMPTY, END_DOWN, END_UP, END_WIRE, FIXED, HELD,
    Kit, LayerUse, MANY, NONE, OBSTRUCT, WindowGraph, gap_strip, gap_violates, is_block, is_fixed,
    is_own, pin_mark, supply_mark,
};
use super::prep::{Crossing, Piece, Window};
use super::{DetailedInput, DetailedOptions, RoutedVia, RoutedWire, Terminal};
use crate::search::{MAX_BACK, SearchGraph, SearchWork, ring_for};

/// The tree nodes that start a search are those whose heuristic is within this many track
/// pitches of the least one.
const SOURCE_SLACK: u64 = 8;

/// The unfinished terminals of a search that get their own aim, the nearest first; the others
/// share one (see [`Aim`]). Every pop computes the line part of each aim, so the cost of a pop
/// grows with this count.
const FULL_AIMS: usize = 8;

/// The units of `Prices::fixed`: a conflict with a shape that is no net costs `fixed / FIXED_ONE`
/// times the price of a conflict with the metal of a net.
pub(super) const FIXED_ONE: u64 = 64;

/// The blocked cost of the reference: `BLOCKCOST` (32) times the minimum width of the layer
/// times 20, once for an edge that is blocked, whatever its length (`drt-global.h`,
/// `FlexGridGraph_maze.cpp`).
pub(super) const BLOCK_COST: u64 = 32 * 20;

/// The cost of a blocked edge on layer `l`, in cost units (16 to a pitch).
pub(super) fn block_cost(kit: &Kit<'_>, l: usize) -> u64 {
    let w = u64::try_from(kit.layers[l].width).unwrap_or(0);
    let pitch = u64::try_from(kit.pitch.max(1)).unwrap_or(1);
    BLOCK_COST * w * 16 / pitch
}

/// The prices of a search, in cost units.
#[derive(Clone, Copy, Debug)]
pub(super) struct Prices {
    pub via: u64,
    pub short: u64,
    pub space: u64,
    pub gap: u64,
    /// The factor of every conflict with an owner that is no net (`FIXED`: an obstruction, a
    /// blockage, a pin no net owns; connected pins and supply wiring belong to a net), in
    /// units of `FIXED_ONE` (`ggFixedShapeCost_` against `ggDRCCost_` in the reference).
    pub fixed: u64,
    /// The price of a notch inside a path (`gap_hops`): twice the price of a spacing violation,
    /// as an edge that breaks a forbidden length costs twice the rule price.
    pub hop: u64,
    pub min_area: u64,
    /// The length multiplier outside the guide.
    pub outside: u64,
    /// The length factor of a wrong-way step.
    pub across: u64,
    /// The length factor of a step along a line that is no track of its layer.
    pub off_track: u64,
    /// The price of a via whose far end is outside the guide of the net.
    pub off_guide_via: u64,
    /// The price of ending a pin at a point other than the preferred one.
    pub access: u64,
    /// The cost form of the reference router: a step costs its length times one plus the
    /// multiples below for the flags it meets (`drc`: the metal of a net, `fixed_mult`: a shape
    /// that is no net, `marker`: a marker), and `short`, `space` and `fixed` stay for the pads
    /// of access points. False: the first pass, whose conflicts cost a flat price per step and
    /// whose marker costs `marker` flat.
    pub per_length: bool,
    /// With `per_length`: the multiple of the length for a conflict with the metal of a net.
    pub drc: u64,
    /// With `per_length`: the multiple of the length for a marker; else its flat price.
    pub marker: u64,
    /// With `per_length`: the multiple of the length for a conflict with a shape that is no net.
    pub fixed_mult: u64,
}

impl Prices {
    /// How many spacing violations a notch inside a path costs: a multiple of a rule price, as
    /// an edge that breaks a forbidden length does in the published router.
    pub const HOP_FACTOR: u64 = 2;

    /// The price of a notch inside a path when a spacing violation costs `space`.
    pub fn hop_of(space: u64) -> u64 {
        Prices::HOP_FACTOR * space
    }

    pub fn of(o: &DetailedOptions) -> Prices {
        Prices {
            via: u64::from(o.via_cost) * 16,
            short: u64::from(o.short_cost) * 16,
            space: u64::from(o.spacing_cost) * 16,
            gap: u64::from(o.gap_cost) * 16,
            fixed: FIXED_ONE,
            hop: Prices::hop_of(u64::from(o.spacing_cost) * 16),
            min_area: u64::from(o.min_area_cost) * 16,
            outside: u64::from(o.outside_guide),
            across: u64::from(o.wrong_way_factor),
            off_track: 1 + u64::from(o.wrong_way_factor),
            off_guide_via: u64::from(o.via_cost) * 16,
            access: u64::from(o.access_cost) * 16,
            per_length: false,
            drc: 0,
            marker: 0,
            fixed_mult: 0,
        }
    }
}

/// What a window hands back: per piece its wires and vias, in the order of its pieces.
#[derive(Clone, Debug, Default)]
pub(super) struct WindowOut {
    /// Per routed net piece: the net index.
    pub nets: Vec<u32>,
    /// Per piece the end of its wires and vias.
    pub ends: Vec<(u32, u32)>,
    /// The wires.
    pub wires: Vec<RoutedWire>,
    /// The vias.
    pub vias: Vec<RoutedVia>,
    /// The points chosen at crossings: crossing index, layer and point, sorted.
    pub cross: Vec<(u32, u8, Point)>,
    /// Pieces whose search found no path.
    pub failed: Vec<u32>,
    /// Nodes of the graph, and search states.
    pub nodes: u64,
    /// Search states of the graph.
    pub states: u64,
    /// Nodes taken from the queue.
    pub pops: u64,
    /// The counters of the window.
    pub ctr: Counters,
    /// Searches run.
    pub searches: u64,
    /// Wire ends extended for the minimum area.
    pub extended: u64,
    /// Searches of the check and reroute loop (also in `searches`).
    pub queue_searches: u64,
    /// Pieces the loop gave new metal.
    pub queue_changed: u64,
    /// The most times one piece was routed in the loop.
    pub queue_most_tries: u32,
    /// The pins that ended at a point other than the preferred one, in the order the pieces were routed.
    pub chosen: Vec<Pick>,
    /// Alternative points offered, and left out.
    pub alt_points: u64,
    /// See `DetailedStats::alt_rejected`.
    pub alt_rejected: u64,
    /// The pins (net, pin) whose preferred point is off the graph, sorted.
    pub off_grid: Vec<(u32, u32)>,
    /// Of those, the pins that have at least one other point on the graph.
    pub off_grid_alt: u64,
    /// True when the window needed more search states than a window may have and was not routed.
    pub too_large: bool,
}

/// A pin that ended at one of its other access points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pick {
    /// The net, an index into the input.
    pub net: u32,
    /// The pin, an index into the terminals of the net.
    pub pin: u32,
    /// The point it ended at.
    pub at: Terminal,
}

/// What a search aims at: the terminal it must end at, in cost positions, with the three prices
/// the heuristic knows beyond the distance.
///
/// **The bound.** For a state `s`, `h(s)` is the sum of
///
/// 1. the distance to the box of the aim along both axes (on an axis with a `wish`: the distance
///    to the wish line), at least the length of every path;
/// 2. `via` per layer between the layer of `s` and the layers of the aim;
/// 3. the track change: on the aim layer, when `s` is on a line that no node of the aim is on,
///    `min(2 * via, (across - 1) * d)` with `d` the distance to the nearest line of the aim
///    (`2 * via` on a layer without wrong-way steps, 0 when the factor is below 2);
/// 4. the least price of stopping at a node of the aim (`min_price`), unless a wish line prices
///    the stop already.
///
/// **Admissible.** The path ends at a node of the aim, on the aim layer, on one of its lines. The
/// line of a path changes by wrong-way steps only (cost `across` per unit, one unit of it is in
/// the distance) or by a via away and a via back (cost at least `2 * via`, the run between them is
/// in the distance). Stopping costs at least the price of the node it stops at. A wish line `w`
/// with the price of a node `|p - w|`: `|line - p| + |p - w| >= |line - w|`.
///
/// **Consistent**, `h(u) <= c(u, v) + h(v)` for every edge `u -> v` (the cost `c` is the length
/// or more, with every price added):
///
/// - a step along the line changes only the distance along it, by at most its length; the track
///   change, the layer term and the stop price do not depend on the position along the line;
/// - a wrong-way step of length `j` changes the distance across by at most `j`, and the track
///   change by at most `(across - 1) * j` (a minimum of two terms that change by at most that;
///   the distance to the nearest line is 1-Lipschitz): in all `across * j`, the length times the
///   factor, which is the cost of the step; a private step is the same edge on fewer nodes;
/// - a via changes the layer term by `via` towards or away from the aim, and the track change
///   (at most `2 * via`) is 0 off the aim layer: leaving the aim layer drops `h` by at most
///   `2 * via - via = via`, entering it by at most `via - 0`; a via costs at least `via`;
/// - the area and arrival classes of a state, the marks and markers only add to the cost of an
///   edge and do not enter `h`; a state of the same node has the same `h`;
/// - a stop costs at least `min_price`, and `h` is at most `min_price` at a node of the aim.
///
/// **Several terminals.** With more than one unfinished terminal a path may stop at the nodes of
/// any of them. The bound of a terminal `T` above is admissible for the stops at `T` alone and
/// consistent, and so is the minimum of them over all unfinished terminals: for the stop set
/// `S = S_1 + ... + S_m` and `h = min_T h_T`,
///
/// - admissible: a path to a stop in `S_j` costs at least `h_j(s)`, which is at least `h(s)`;
/// - consistent: for an edge `u -> v` let `j` be the terminal with `h(v) = h_j(v)`; then
///   `h(u) <= h_j(u) <= c(u, v) + h_j(v) = c(u, v) + h(v)`;
/// - at a stop of `S_j`, `h(s) <= h_j(s)` is at most the price of the stop.
///
/// Terminals beyond the `FULL_AIMS` nearest are bounded together by one aim whose box is the box
/// of all their nodes, whose layers are the span of their layers and whose stop price is the
/// least of theirs, without a track change or a wish line. Each term of it is at most the term of
/// the full bound of any of its terminals (the distance to a box that holds a node is at most the
/// distance to the node, the same for the span of layers and for the least price), so it is
/// admissible for each of them, and consistent by the same terms that make a single bound
/// consistent without the track change. The start nodes are chosen on the distance to the
/// nearest terminal alone (`plain`), so the least cost of a search is that of the search
/// without a heuristic; only the order in which equal keys come depends on it.
#[derive(Clone, Debug, Default)]
struct Aim {
    /// The box in cost positions: `x` low and high, `y` low and high.
    x: (i64, i64),
    y: (i64, i64),
    /// The wish line of a free crossing on the across axis of the aim layer, when its stops are
    /// priced by the distance from it and the nodes are all on one side or at it.
    wish_x: Option<i64>,
    wish_y: Option<i64>,
    /// The lowest and the highest layer of the nodes of the aim.
    layers: (i64, i64),
    /// The least price of stopping at a candidate node.
    min_price: u64,
    /// The aim layer when the aim is one terminal on one layer, and the sorted line positions of
    /// its nodes: the track change is counted then.
    line_layer: Option<usize>,
    lines: Vec<i64>,
    /// The wish line while the aim is built.
    wish: Option<i64>,
}

/// The wish line `w` of a free crossing whose candidates are (line position, price) with the
/// price `|p - w|` for every one of them, when `w` is the only such line.
fn wish_of(cands: &[(i64, u64)]) -> Option<i64> {
    let &(p, c) = cands.iter().min_by_key(|x| x.1)?;
    let fits = |w: i64| {
        cands
            .iter()
            .all(|&(q, price)| (q - w).unsigned_abs() == price)
    };
    let (lo, hi) = (p - c as i64, p + c as i64);
    match (fits(lo), fits(hi)) {
        (true, false) => Some(lo),
        (false, true) => Some(hi),
        (true, true) if lo == hi => Some(lo),
        _ => None,
    }
}

impl Aim {
    /// A single node at (`x`, `y`) on layer `l`.
    #[cfg(test)]
    fn point(x: i64, y: i64, l: usize) -> Aim {
        Aim {
            x: (x, x),
            y: (y, y),
            layers: (l as i64, l as i64),
            ..Aim::default()
        }
    }

    #[inline]
    fn axis(v: i64, (lo, hi): (i64, i64), wish: Option<i64>) -> u64 {
        match wish {
            Some(w) => (v - w).unsigned_abs(),
            None => (lo - v).max(v - hi).max(0).unsigned_abs(),
        }
    }

    #[inline]
    fn dx(&self, v: i64) -> u64 {
        Aim::axis(v, self.x, self.wish_x)
    }

    #[inline]
    fn dy(&self, v: i64) -> u64 {
        Aim::axis(v, self.y, self.wish_y)
    }

    /// The distance of the line position `line` to the nearest line of the aim.
    fn line_gap(&self, line: i64) -> u64 {
        let k = self.lines.partition_point(|&a| a < line);
        let lo = k
            .checked_sub(1)
            .map(|j| (line - self.lines[j]).unsigned_abs());
        let hi = self.lines.get(k).map(|&a| (a - line).unsigned_abs());
        match (lo, hi) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => 0,
        }
    }
}

/// The aims of a search from the aims of its unfinished terminals with their distance from the
/// last connected node: the nearest (the first of equal distance), the next `FULL_AIMS - 1` and,
/// for the others, one aim over all of them (see [`Aim`]).
fn combine_aims(mut all: Vec<(u64, Aim)>) -> (Aim, Vec<Aim>) {
    all.sort_by_key(|x| x.0);
    let mut it = all.into_iter().map(|x| x.1);
    let first = it.next().unwrap_or_default();
    let mut more: Vec<Aim> = it.by_ref().take(FULL_AIMS - 1).collect();
    let mut rest: Option<Aim> = None;
    for a in it {
        let r = rest.get_or_insert_with(|| Aim {
            x: (i64::MAX, i64::MIN),
            y: (i64::MAX, i64::MIN),
            layers: (i64::MAX, i64::MIN),
            min_price: u64::MAX,
            ..Aim::default()
        });
        r.x = (r.x.0.min(a.x.0), r.x.1.max(a.x.1));
        r.y = (r.y.0.min(a.y.0), r.y.1.max(a.y.1));
        r.layers = (r.layers.0.min(a.layers.0), r.layers.1.max(a.layers.1));
        r.min_price = r.min_price.min(a.min_price);
    }
    more.extend(rest);
    (first, more)
}

/// How a path leaves a node, for the price of the metal end it makes there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leave {
    /// Along the line, upwards in the coordinate when true.
    Wire(bool),
    /// By a via up when true, down when false.
    Via(bool),
    /// The path ends here.
    Stop,
}

/// The pad of an access via on layer `on`, for a pin on layer `l`: the pads are those on `l` and
/// on the layer below it.
fn access_on(pads: &[Option<Rect>; 2], l: usize, on: usize) -> Option<Rect> {
    if on == l {
        pads[0]
    } else if on + 1 == l {
        pads[1]
    } else {
        None
    }
}

/// True when two of `shapes` of one net on layer `lib` are apart and closer than the spacing
/// of one owner, with no shape filling the gap between them.
fn has_notch(
    tech: &sc_drc::Tech,
    lib: usize,
    shapes: &[Rect],
    skip: impl Fn(usize, usize) -> bool,
) -> bool {
    let filled = |r: Rect| {
        shapes
            .iter()
            .any(|q| q.lo.x <= r.lo.x && q.lo.y <= r.lo.y && q.hi.x >= r.hi.x && q.hi.y >= r.hi.y)
    };
    (0..shapes.len()).any(|x| {
        (x + 1..shapes.len()).any(|y| {
            !skip(x, y)
                && gap_violates(tech, lib, shapes[x], shapes[y])
                && !gap_strip(shapes[x], shapes[y]).is_some_and(filled)
        })
    })
}

/// What a run began at.
#[derive(Clone, Copy)]
enum Landing {
    /// The run began in the tree (or at a node with no pad): its area is there.
    Tree,
    /// The run is longer than the path the node can read: it began earlier, by a via not seen.
    Cut,
    /// A via from this layer.
    Via(usize),
    /// The access via of the pin the search started from, with its pad on the terminal layer and
    /// on the layer below.
    Access([Option<Rect>; 2]),
}

/// How a path came to a node of one layer: the nodes since it began there, the node itself
/// first.
#[derive(Clone, Copy)]
struct Run {
    landing: Landing,
    pts: [(u32, u32); MAX_BACK + 1],
    n: usize,
}

impl Run {
    /// The length of the wire of the run, in DBU: the distance from where it began to the node,
    /// along the steps and across the jogs.
    fn length(&self, g: &super::graph::Grid) -> i32 {
        self.pts[..self.n]
            .windows(2)
            .map(|w| {
                let ((i, c), (j, d)) = (w[0], w[1]);
                (g.coords[c as usize] - g.coords[d as usize]).abs()
                    + (g.lines[i as usize] - g.lines[j as usize]).abs()
            })
            .sum()
    }
}

/// What the second via of a short run is: a via of the path to a layer, or the access via of the
/// pin the path stops at, with its pad on the terminal layer and on the layer below.
#[derive(Clone, Copy)]
enum Second {
    Via(usize),
    Access([Option<Rect>; 2]),
}

/// The search of one piece over the shared graph.
struct NetView<'a> {
    kit: &'a Kit<'a>,
    g: &'a WindowGraph,
    me: u32,
    prices: Prices,
    /// What the search aims at: the nearest unfinished terminal.
    aim: Aim,
    /// The other aims of a search with several unfinished terminals (at most `FULL_AIMS - 1`
    /// terminals and one aim for the rest); the heuristic is the least over all of them.
    more: Vec<Aim>,
    /// Per layer: lines and coordinates allowed, half open.
    region: &'a [(u32, u32, u32, u32)],
    /// One flag per layer, column and row of the window: inside the guide of the piece.
    guide: &'a [bool],
    /// Per node the epoch at which it is an unconnected terminal.
    target: &'a [u32],
    epoch: u32,
    /// Per node: true when stopping there needs the minimum-area price (an access via pad).
    pad: &'a [bool],
    /// Per target node, the index plus one into `pad_rects` of the access via pad of a point of
    /// a pin set (0: none).
    pad_at: &'a [u32],
    pad_rects: &'a [[Option<Rect>; 2]],
    /// The pads of the access vias of the nodes the search starts from at the pad of a pin.
    roots: &'a [[Option<Rect>; 2]],
    /// Per node, the index plus one into `roots` (0: no pad).
    root_at: &'a [u32],
    /// Per node what stopping there costs.
    price: &'a [u32],
    /// The marker prices of the window.
    extra: &'a Extra,
    states: usize,
    ring: usize,
}

/// The marker prices of a window, per node: the wire step to the next coordinate and the via
/// site, from the violations and their history over it. Empty vectors cost nothing.
#[derive(Clone, Debug, Default)]
pub(super) struct Extra {
    pub wire: Vec<u32>,
    pub via: Vec<u32>,
    /// Per layer the price of each wrong-way site; empty without.
    pub across: Vec<Vec<u32>>,
}

impl Extra {
    #[inline]
    fn wire(&self, n: usize) -> u64 {
        self.wire.get(n).map_or(0, |&v| u64::from(v))
    }

    #[inline]
    fn via(&self, n: usize) -> u64 {
        self.via.get(n).map_or(0, |&v| u64::from(v))
    }

    #[inline]
    fn across(&self, l: usize, site: usize) -> u64 {
        self.across
            .get(l)
            .and_then(|a| a.get(site))
            .map_or(0, |&v| u64::from(v))
    }
}

impl NetView<'_> {
    /// (layer, line, coordinate, state) of a state.
    #[inline]
    fn decode(&self, v: u32) -> (usize, u32, u32, u32) {
        let x = self.decode_cls(v);
        (x.0, x.1, x.2, x.3)
    }

    /// [`NetView::decode`] with the arrival class of the state (`CLS_*`, `CLS_START` on a layer
    /// without end rules).
    #[inline]
    fn decode_cls(&self, v: u32) -> (usize, u32, u32, u32, u32) {
        let mut l = self.g.grids.len() - 1;
        while self.g.grids[l].base_state > v {
            l -= 1;
        }
        let g = &self.g.grids[l];
        let d = v - g.base_state;
        let n = g.div_k.quot(d);
        let kk = d - n * g.k;
        let (cls, k) = if g.sided {
            (kk / g.kc, kk % g.kc)
        } else {
            (CLS_START, kk)
        };
        let nc = g.coords.len() as u32;
        let i = g.div_nc.quot(n);
        (l, i, n - i * nc, k, cls)
    }

    /// The state a search starts in at node `n`: at the pad of a pin (`at_pad`) with no area yet,
    /// or in the tree with its area. A layer with short-run states starts a pad as after a via,
    /// so that the run since the pad is known.
    fn source_state(&self, n: u32, at_pad: bool) -> u32 {
        if at_pad {
            self.start_state(n)
        } else {
            self.state_of_node(n, u32::MAX)
        }
    }

    /// The state of a path that starts at the pad of a pin at node `n`, in `view`.
    fn start_state(&self, n: u32) -> u32 {
        let l = self.g.layer_of(n);
        let g = &self.g.grids[l];
        if g.h == NONE {
            self.state_of_node(n, 0)
        } else {
            g.base_state + (n - g.base) * g.k + self.after_via(l)
        }
    }

    /// The state at the end of a via on layer `l`.
    #[inline]
    fn after_via(&self, l: usize) -> u32 {
        let g = &self.g.grids[l];
        if g.h == NONE { 0 } else { g.h + 1 }
    }

    /// The offset of arrival class `cls` inside the states of a node of layer `g`.
    #[inline]
    fn class_offset(g: &super::graph::Grid, cls: u32) -> u32 {
        if g.sided { cls * g.kc } else { 0 }
    }

    #[inline]
    fn state(&self, l: usize, i: u32, c: u32, k: u32, cls: u32) -> u32 {
        let g = &self.g.grids[l];
        g.base_state + (i * g.coords.len() as u32 + c) * g.k + Self::class_offset(g, cls) + k
    }

    /// The state `k` of a node, clamped.
    #[inline]
    fn state_of_node(&self, n: u32, k: u32) -> u32 {
        let l = self.g.layer_of(n);
        let g = &self.g.grids[l];
        g.base_state + (n - g.base) * g.k + k.min(g.k_area - 1)
    }

    /// The node of a state.
    #[inline]
    fn node_of_state(&self, v: u32) -> u32 {
        let mut l = self.g.grids.len() - 1;
        while self.g.grids[l].base_state > v {
            l -= 1;
        }
        let g = &self.g.grids[l];
        g.base + g.div_k.quot(v - g.base_state)
    }

    /// The distance part of the heuristic of the nearest terminal of a grid state on layer `l`
    /// at the cost positions `line` and `coord`: the distance to the aim and the vias to its
    /// layers. It is the whole heuristic of the start nodes' choice.
    #[inline]
    fn dist_at(&self, l: usize, line: i64, coord: i64) -> u64 {
        self.dist_a(&self.aim, l, line, coord)
    }

    /// [`Self::dist_at`] for the aim `a`.
    #[inline]
    fn dist_a(&self, a: &Aim, l: usize, line: i64, coord: i64) -> u64 {
        let (x, y) = if self.kit.layers[l].horizontal {
            (coord, line)
        } else {
            (line, coord)
        };
        a.dx(x) + a.dy(y) + self.layer_h(a, l)
    }

    /// The vias between layer `l` and the layers of the aim `a`.
    #[inline]
    fn layer_h(&self, a: &Aim, l: usize) -> u64 {
        let l = l as i64;
        let (lo, hi) = a.layers;
        (lo - l).max(l - hi).max(0).unsigned_abs() * self.prices.via
    }

    /// The part of the heuristic of the aim `a` that depends on the line only (not on the
    /// position along it): the track change and the stop price. See [`Aim`].
    #[inline]
    fn line_h(&self, a: &Aim, l: usize, line: i64) -> u64 {
        let mut h = a.min_price;
        if a.line_layer == Some(l) {
            let d = a.line_gap(line);
            if d > 0 {
                let via2 = 2 * self.prices.via;
                h += if self.kit.layers[l].wrong_way {
                    via2.min(self.prices.across.saturating_sub(1) * d)
                } else {
                    via2
                };
            }
        }
        h
    }

    /// The aim `k`: 0 is the nearest terminal, the others are `more`.
    #[inline]
    fn aim_k(&self, k: usize) -> &Aim {
        if k == 0 { &self.aim } else { &self.more[k - 1] }
    }

    /// The heuristic of a grid state on layer `l` at the cost positions `line` and `coord`: the
    /// same value as [`SearchGraph::heuristic`], without decoding the state. The least of the
    /// bounds of the aims.
    #[inline]
    fn h_at(&self, l: usize, line: i64, coord: i64) -> u64 {
        let one = |a: &Aim| self.dist_a(a, l, line, coord) + self.line_h(a, l, line);
        self.more.iter().fold(one(&self.aim), |m, a| m.min(one(a)))
    }

    /// The distance part of the heuristic of state `v`.
    #[inline]
    fn plain(&self, v: u32) -> u64 {
        let (l, i, c, _) = self.decode(v);
        let g = &self.g.grids[l];
        self.dist_at(l, g.pos_line[i as usize], g.pos_coord[c as usize])
    }

    #[inline]
    fn in_guide(&self, l: usize, i: u32, c: u32) -> bool {
        let g = &self.g.grids[l];
        let (nx, ny) = self.g.size;
        let (x, y) = if self.kit.layers[l].horizontal {
            (
                usize::from(g.cell_coord[c as usize]),
                usize::from(g.cell_line[i as usize]),
            )
        } else {
            (
                usize::from(g.cell_line[i as usize]),
                usize::from(g.cell_coord[c as usize]),
            )
        };
        self.guide[(l * ny + y) * nx + x]
    }

    /// The price of a via site whose pad would face metal of this net across a gap under the
    /// spacing.
    #[inline]
    fn gap(&self, m: u32) -> u64 {
        if reads_as_own(m, self.me) {
            self.prices.gap
        } else {
            0
        }
    }

    /// The price of a via site whose cut would break a cut spacing table with a cut of this net
    /// that no run of the path joins: the forbidden via to via length of a pair from two pieces
    /// of a net, or a piece and the tree.
    #[inline]
    fn cut_pair(&self, m: u32) -> u64 {
        if is_own(m, self.me) {
            self.prices.hop
        } else {
            0
        }
    }

    /// True when metal of another owner lies in an end region of the `END_*` shape `kind` at
    /// `node`, on the high (`hi`) or the low side along the wires.
    #[inline]
    fn end_hit(&self, node: usize, kind: usize, hi: bool) -> bool {
        if !self.kit.ends {
            return false;
        }
        let m = self.g.marks.end_at(node, kind, hi);
        m != EMPTY && !is_own(m, self.me)
    }

    /// The price of the metal ends a path makes at `node` when it came with class `arrival` and
    /// leaves as `leave`. A pad of a via ends the metal on the side the wire does not use, on
    /// both sides when the path comes and leaves by vias (the pads of the two vias are one
    /// metal), and a path that stops at a via ends in the pad. A wire running through has no
    /// end, and a path that starts here has no price.
    #[inline]
    fn pad_end(&self, node: usize, arrival: u32, leave: Leave) -> u64 {
        if !self.kit.ends {
            return 0;
        }
        // The pad of the arriving via on this layer: the top pad of a via from below, the bottom
        // pad of one from above.
        let arriving = if arrival == CLS_UP { END_DOWN } else { END_UP };
        let both = |kind: usize| self.end_hit(node, kind, false) || self.end_hit(node, kind, true);
        let hit = match (arrival, leave) {
            (CLS_UP | CLS_DOWN, Leave::Wire(up)) => self.end_hit(node, arriving, !up),
            (CLS_UP | CLS_DOWN, Leave::Via(up)) => {
                both(arriving) || both(if up { END_UP } else { END_DOWN })
            }
            (CLS_UP | CLS_DOWN, Leave::Stop) => both(arriving),
            // Along the line from the low side: the open side of the pad is the high one.
            (CLS_LO | CLS_HI, Leave::Via(up)) => {
                self.end_hit(node, if up { END_UP } else { END_DOWN }, arrival == CLS_LO)
            }
            _ => false,
        };
        if hit { self.prices.space } else { 0 }
    }

    /// How the path came to the node (`l`, `i`, `c`) on its layer: the nodes of the layer since
    /// it began there (by a via, or at the pad of a pin the search starts from), at most
    /// [`MAX_BACK`] steps back; `back` is the best path found to the node. Jogs are nodes of the
    /// run like steps. A node that is the end of a via is a run of one node.
    fn arrival(&self, l: usize, i: u32, c: u32, back: &[u32]) -> Run {
        let mut run = Run {
            landing: Landing::Tree,
            pts: [(i, c); MAX_BACK + 1],
            n: 1,
        };
        let mut k = 0;
        while k < back.len() {
            let (bl, bi, bc, _) = self.decode(back[k]);
            if bl == l {
                run.pts[run.n] = (bi, bc);
                run.n += 1;
            } else {
                // A stack that goes up and comes back to the same node leaves the run as it
                // was; otherwise the run began at this via.
                let start = run.pts[run.n - 1];
                let back_here = back[k + 1..].iter().position(
                    |&q| matches!(self.decode(q), (ql, qi, qc, _) if ql == l && (qi, qc) == start),
                );
                if let Some(d) = back_here {
                    k += d + 1;
                } else {
                    run.landing = Landing::Via(bl);
                    return run;
                }
            }
            k += 1;
        }
        if back.len() < MAX_BACK {
            // The path began here: at the pad of a pin, when the search started from one.
            let (si, sc) = run.pts[run.n - 1];
            let at = self.root_at[self.g.grids[l].node(si, sc) as usize];
            if at > 0 {
                run.landing = Landing::Access(self.roots[at as usize - 1]);
            }
        } else {
            // The chain may go on: the run is longer than what is read.
            run.landing = Landing::Cut;
        }
        run
    }

    /// The state of the minimum area at the node for state `k`: `k` itself, or for the states of
    /// a run the length of the run since the via or pad it began at. A run that began in the
    /// tree has its area; one that is longer than what the node reads has at least the length it
    /// reads.
    #[inline]
    fn area_state(g: &super::graph::Grid, k: u32, run: Option<&Run>) -> u32 {
        if k < g.h {
            return k;
        }
        let last = g.k_area - 1;
        match run {
            Some(r) if matches!(r.landing, Landing::Via(_) | Landing::Access(_)) => {
                (r.length(g) / g.q).min(last as i32).max(0) as u32
            }
            Some(r) if matches!(r.landing, Landing::Cut) => {
                (r.length(g) / g.q).min(last as i32).max(0) as u32
            }
            _ => last,
        }
    }

    /// The price of a via from the node (`l`, `i`, `c`) to `to`, or of stopping at an access via
    /// (`to`), for the way the path came here (`run`): the metal of the run is the pad of the
    /// via it began at, the wires of its steps and jogs, and the pad of the via that leaves. Two
    /// of these shapes that are apart and closer than the spacing of the layer ask of one owner,
    /// with no shape of the run filling the gap between them, are a spacing violation of the net
    /// with itself (a notch). The pads at the two ends facing each other, the first pad and a
    /// jog, a jog and the last pad all fall under it. When both vias come from one layer their
    /// pads on it are priced the same way. The marks see the shapes of earlier paths only; this
    /// is the same rule on the path itself. `hop` per layer in violation.
    #[allow(
        clippy::too_many_lines,
        reason = "the shapes of one run and their pairs"
    )]
    fn hop(&self, l: usize, run: &Run, to: Option<Second>) -> u64 {
        let g = &self.g.grids[l];
        // A run of one node has no gap: the vias are one stack.
        if run.n == 1 && matches!(run.landing, Landing::Via(_)) {
            return 0;
        }
        let kit = self.kit;
        let at = |(i, c): (u32, u32)| {
            let (a, b) = (g.lines[i as usize], g.coords[c as usize]);
            if kit.layers[l].horizontal {
                Point { x: b, y: a }
            } else {
                Point { x: a, y: b }
            }
        };
        // The pad of the via between layer `l` and `o` on the layer `on`, at `p`.
        let pad = |o: usize, on: usize, p: Point| {
            let pair = &kit.pairs[o.min(l)];
            moved(
                if on == o.min(l) {
                    pair.bottom
                } else {
                    pair.top
                },
                p,
            )
        };
        let here = at(run.pts[0]);
        let last = at(run.pts[run.n - 1]);
        let second = |on: usize| match to? {
            Second::Via(t) => (on == l || on == t).then(|| pad(t, on, here)),
            Second::Access(r) => access_on(&r, l, on),
        };
        let first = |on: usize| match run.landing {
            Landing::Via(f) => (on == l || on == f).then(|| pad(f, on, last)),
            Landing::Access(r) => access_on(&r, l, on),
            Landing::Tree | Landing::Cut => None,
        };
        let from_layer = match run.landing {
            Landing::Via(f) => Some(f),
            Landing::Access(_) => l.checked_sub(1),
            Landing::Tree | Landing::Cut => None,
        };
        // The shapes of the run on layer `l`: the first pad, the wires, the last pad.
        let mut shapes = [Rect::default(); MAX_BACK + 3];
        let mut ns = 0;
        // The first leg that is a jog (nearest the node), and with the first pad present the
        // legs from it on: the jogs priced when they were taken.
        let mut skip_from = usize::MAX;
        if let Some(r) = first(l) {
            shapes[ns] = r;
            ns += 1;
        }
        let hw = kit.layers[l].width / 2;
        let mut j = 0;
        while j + 1 < run.n {
            // A wire runs along the steps of one line, or along a jog of one coordinate.
            let along = |x: usize| run.pts[x].0 == run.pts[x + 1].0;
            let mut e = j + 1;
            while e + 1 < run.n && along(e) == along(j) {
                e += 1;
            }
            let (a, b) = (run.pts[j], run.pts[e]);
            if !along(j) && skip_from == usize::MAX {
                skip_from = ns;
            }
            let (p, q) = (at(a), at(b));
            shapes[ns] = Rect {
                lo: Point {
                    x: p.x.min(q.x) - hw,
                    y: p.y.min(q.y) - hw,
                },
                hi: Point {
                    x: p.x.max(q.x) + hw,
                    y: p.y.max(q.y) + hw,
                },
            };
            ns += 1;
            j = e;
        }
        let has_first = first(l).is_some();
        let lib = usize::from(kit.layers[l].lib);
        let mut price = 0;
        if to.is_some() {
            let Some(tail) = second(l) else {
                return 0;
            };
            let legs = ns;
            shapes[ns] = tail;
            ns += 1;
            // The first pad against the jogs is priced at the jog, once.
            let skip = |x: usize, y: usize| has_first && x == 0 && y >= skip_from && y < legs;
            if has_notch(kit.tech, lib, &shapes[..ns], skip) {
                price += self.prices.hop;
            }
        } else if has_notch(kit.tech, lib, &shapes[..ns], |_, _| false) {
            // At a jog: the first pad against the wires so far.
            price += self.prices.hop;
        }
        // The vias come from one layer: their pads on it face each other as well.
        if to.is_some()
            && let Some(f) = from_layer
            && f != l
            && let (Some(a), Some(b)) = (first(f), second(f))
            && gap_violates(kit.tech, usize::from(kit.layers[f].lib), a, b)
        {
            price += self.prices.hop;
        }
        if self.cuts_clash(l, run, to, here, last) {
            price += self.prices.hop;
        }
        price
    }

    /// True when the vias of a run come from one layer and go to one layer and their cuts, at
    /// `last` and `here`, are two cuts of one owner on one cut layer that break the cut spacing
    /// or its table: a track change one pitch apart.
    fn cuts_clash(
        &self,
        l: usize,
        run: &Run,
        to: Option<Second>,
        here: Point,
        last: Point,
    ) -> bool {
        let (Some(Second::Via(t)), Landing::Via(f)) = (to, run.landing) else {
            return false;
        };
        if f != t {
            return false;
        }
        let pair = &self.kit.pairs[t.min(l)];
        let (a, b) = (moved(pair.cut, last), moved(pair.cut, here));
        self.kit
            .tech
            .cut_pair_violates(usize::from(pair.cut_lib), a, b)
    }

    #[inline]
    fn conflict(&self, m: u32, price: u64, block: u64) -> u64 {
        fixed_cost(m, self.me, price, self.prices.fixed, block)
    }

    /// What the marks and the markers at a site add to a step of base cost `base` (its length, or
    /// the price of a via): in the cost form of the reference, `base` times the multiples of the
    /// flags (the metal of a net, a shape that is no net, a marker); in the first pass the flat
    /// prices of the short and the spacing mark and of the marker.
    #[inline]
    fn site(&self, l: usize, base: u64, short: u32, space: u32, marker: u64) -> u64 {
        let p = &self.prices;
        if !p.per_length {
            let m = if marker > 0 { p.marker } else { 0 };
            return self.conflict(short, p.short, block_cost(self.kit, l))
                + self.conflict(space, p.space, 0)
                + m;
        }
        let own = |m: u32| is_own(m, self.me);
        let routed = |m: u32| m != EMPTY && !own(m) && !is_fixed(m) && !is_block(m);
        let shape = |m: u32| !own(m) && (is_fixed(m) || is_block(m));
        let mut mult = 0;
        if routed(short) || routed(space) {
            mult += p.drc;
        }
        if shape(short) || shape(space) {
            mult += p.fixed_mult;
        }
        // A blocked edge pays the blocked cost once, whatever its length.
        let block = if is_block(short) && !own(short) {
            block_cost(self.kit, l)
        } else {
            0
        };
        if marker > 0 {
            mult += p.marker;
        }
        base * mult + block
    }

    /// The price of a via site that is forbidden (a planar access point off the tracks): a short,
    /// at the routed price, as it is no conflict with a shape.
    #[inline]
    fn blocked_via(&self) -> u64 {
        self.prices.short
    }

    /// The state at `to_c` of a step along the line from a node reached by `run`, whose area
    /// state is `ke` and whose step is `len` long: the state of a short run when the node is
    /// under `reach` from the last turn or via, else the area of the wire since the via.
    fn after_run(g: &super::graph::Grid, run: &Run, ke: u32, len: i32, to_c: u32) -> u32 {
        let last = g.k_area as i32 - 1;
        let line = run.pts[0].0;
        // Where the wire on this line began: at the last jog, else at the via.
        let turn = (1..run.n).find(|&x| run.pts[x].0 != line);
        let origin = match (turn, run.landing) {
            (Some(x), _) => Some(run.pts[x - 1].1),
            (None, Landing::Tree | Landing::Cut) => None,
            (None, _) => Some(run.pts[run.n - 1].1),
        };
        if let Some(o) = origin
            && (g.coords[to_c as usize] - g.coords[o as usize]).abs() < g.reach
        {
            return g.h;
        }
        match run.landing {
            Landing::Tree => ke,
            _ => ((run.length(g) + len) / g.q).min(last).max(0) as u32,
        }
    }

    /// The price of the minimum area at the node, leaving with the area state `k`
    /// ([`NetView::area_state`]).
    #[inline]
    fn overhead(&self, l: usize, i: u32, c: u32, k: u32) -> u64 {
        let g = &self.g.grids[l];
        if k + 1 >= g.k_area {
            return 0;
        }
        let missing = g.need - (k as i32) * g.q;
        let n = g.node(i, c) as usize;
        let marks = &self.g.marks;
        let free = |m: usize| marks.wire_space[m] == EMPTY || is_own(marks.wire_space[m], self.me);
        let room_up = (c as usize + 1) < g.coords.len() && free(n);
        let room_dn = c > 0 && free(n - 1);
        if !(room_up || room_dn) {
            return self.prices.min_area;
        }
        let len = (self.kit.pos(missing) - self.kit.pos(0)).unsigned_abs();
        if !self.kit.ends {
            return len;
        }
        // The stub grown for the area is a wire end, at the node nearest its tip: it is priced
        // when every side with room has another owner's metal in the end regions of that end.
        let nc = g.coords.len();
        let here = g.coords[c as usize];
        let tip = |up: bool| {
            let t = if up { here + missing } else { here - missing };
            let k = if up {
                g.coords.partition_point(|&v| v < t).min(nc - 1)
            } else {
                g.coords.partition_point(|&v| v <= t).saturating_sub(1)
            };
            self.end_hit(g.node(i, k as u32) as usize, END_WIRE, up)
        };
        if room_up && !tip(true) || room_dn && !tip(false) {
            len
        } else {
            len + self.prices.space
        }
    }
}

impl SearchGraph for NetView<'_> {
    fn nodes(&self) -> usize {
        self.states
    }

    fn ring(&self) -> usize {
        self.ring
    }

    #[inline]
    fn heuristic(&self, v: u32) -> u64 {
        let (l, i, c, _) = self.decode(v);
        let g = &self.g.grids[l];
        self.h_at(l, g.pos_line[i as usize], g.pos_coord[c as usize])
    }

    #[inline]
    fn stop(&self, v: u32, back: &[u32]) -> Option<u64> {
        let n = self.node_of_state(v);
        if self.target[n as usize] != self.epoch {
            return None;
        }
        let price = u64::from(self.price[n as usize]);
        let (l, i, c, k, cls) = self.decode_cls(v);
        let g = &self.g.grids[l];
        let node = g.node(i, c) as usize;
        let run = (k >= g.h).then(|| self.arrival(l, i, c, back));
        // The pad of the via the path stops with is a metal end; the area counts at a pin pad.
        let area = if self.pad[n as usize] {
            self.overhead(l, i, c, Self::area_state(g, k, run.as_ref()))
        } else {
            0
        };
        // The access via of a point of a pin set that is not in the shapes yet is the second via
        // of a short run.
        let at = self.pad_at[n as usize];
        let hop = match &run {
            Some(r) if at > 0 => {
                self.hop(l, r, Some(Second::Access(self.pad_rects[at as usize - 1])))
            }
            _ => 0,
        };
        Some(price + area + hop + self.pad_end(node, cls, Leave::Stop))
    }

    #[inline]
    fn lookback(&self, v: u32) -> usize {
        let (l, _, _, k) = self.decode(v);
        let h = self.g.grids[l].h;
        if !self.kit.hops || h == NONE {
            0
        } else if k >= h {
            MAX_BACK
        } else {
            1
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the steps, the two vias and the wrong-way steps in order"
    )]
    fn edges(&self, v: u32, back: &[u32], mut f: impl FnMut(u32, u64, u64)) {
        let (l, i, c, k, cls) = self.decode_cls(v);
        let g = &self.g.grids[l];
        // A line made only for the coordinate of a point is no way across.
        let usable = |g: &super::graph::Grid, i: u32| g.usable[i as usize];
        if !usable(g, i) {
            return;
        }
        let (r_i0, r_i1, r_c0, r_c1) = self.region[l];
        debug_assert!(i >= r_i0 && i < r_i1);
        let marks = &self.g.marks;
        let node = g.node(i, c) as usize;
        let p = g.pos_coord[c as usize];
        // Only the states after a via or a short run price the next via: a longer run, and a
        // path that starts in the tree, are far enough from the vias that began them.
        let run = (k >= g.h).then(|| self.arrival(l, i, c, back));
        let ke = Self::area_state(g, k, run.as_ref());
        // A path does not step back on its line: it would hide the run from the price of the
        // via that follows; the wire a minimum area asks for is grown after the window.
        let behind = if g.h == NONE {
            None
        } else {
            back.first()
                .map(|&b| self.decode(b))
                .filter(|x| x.0 == l && x.1 == i)
                .map(|x| x.2)
        };
        // The guide flag of a step along the line is at `gbase + cell * gstride`; the line's
        // cell is the same for every step, so it is looked up once (`in_guide` has the form).
        let (gbase, gstride) = {
            let (nx, ny) = self.g.size;
            let line = usize::from(g.cell_line[i as usize]);
            if self.kit.layers[l].horizontal {
                ((l * ny + line) * nx, 1)
            } else {
                (l * ny * nx + line, nx)
            }
        };
        // The heuristic of a step along the line: the part of the line and of the layer is the
        // same for every step, so it is computed once per aim.
        let horizontal = self.kit.layers[l].horizontal;
        let n_aims = 1 + self.more.len();
        // Per aim: the part of the bound that is the same along the line, and the interval
        // (or the wish line) of the aim along it.
        let mut along = [(0u64, 0i64, 0i64, None::<i64>); FULL_AIMS + 1];
        for (k, slot) in along.iter_mut().enumerate().take(n_aims) {
            let a = self.aim_k(k);
            let line_pos = g.pos_line[i as usize];
            let base = self.line_h(a, l, line_pos)
                + self.layer_h(a, l)
                + if horizontal {
                    a.dy(line_pos)
                } else {
                    a.dx(line_pos)
                };
            *slot = if horizontal {
                (base, a.x.0, a.x.1, a.wish_x)
            } else {
                (base, a.y.0, a.y.1, a.wish_y)
            };
        }
        let h_along = |pc: i64| {
            let mut m = u64::MAX;
            for &(base, lo, hi, wish) in &along[..n_aims] {
                m = m.min(base + Aim::axis(pc, (lo, hi), wish));
            }
            m
        };
        // The states of the line: `row + coordinate * k + k'`.
        let row = g.base_state + i * g.coords.len() as u32 * g.k;
        let last_area = g.k_area as i32 - 1;
        // A step to coordinate `$to_c`, whose marks are at node `$mark` (a macro, so that the
        // callback is called without a dynamic dispatch).
        macro_rules! step {
            ($to_c:expr, $mark:expr, $up:expr) => {{
                let (to_c, mark) = ($to_c, $mark);
                if behind != Some(to_c) {
                    let len = (g.coords[to_c as usize] - g.coords[c as usize]).abs();
                    let pc = g.pos_coord[to_c as usize];
                    let mut cost = (pc - p).unsigned_abs();
                    let base = cost;
                    if g.off_track[i as usize] {
                        cost *= self.prices.off_track;
                    }
                    if !self.guide[gbase + usize::from(g.cell_coord[to_c as usize]) * gstride] {
                        cost += cost * self.prices.outside;
                    }
                    cost += self.site(
                        l,
                        base,
                        marks.wire_short[mark],
                        marks.wire_space[mark],
                        self.extra.wire(mark),
                    );
                    // A via arrived here and the wire leaves: the pad ends the metal behind.
                    cost += self.pad_end(node, cls, Leave::Wire($up));
                    // A layer without a minimum-area state has none to count.
                    let mut tk = if last_area == 0 {
                        0
                    } else {
                        (ke as i32 + len / g.q).min(last_area) as u32
                    };
                    if let Some(r) = &run {
                        tk = Self::after_run(g, r, ke, len, to_c);
                    }
                    // The step arrives from the low side when it goes up.
                    let at = Self::class_offset(g, if $up { CLS_LO } else { CLS_HI });
                    f(row + to_c * g.k + at + tk, cost, h_along(pc));
                }
            }};
        }
        // A line that is no track of a layer with `LEF58_RIGHTWAYONGRIDONLY` is a place for a
        // via (the access point) and no wire runs along it.
        let along = !(g.off_track[i as usize] && self.kit.on_grid(l));
        if along && c + 1 < r_c1 {
            step!(c + 1, node, true);
        }
        if along && c > r_c0 {
            step!(c - 1, node - 1, false);
        }
        // A path does not go back by the via it came by: the detour is no wire, and the zigzag
        // that follows hides the run (and the first via of it) from the price of the next via.
        let came_by = |to: usize, j: u32, d: u32| {
            back.first().is_some_and(|&b| {
                self.decode(b).0 == to && self.decode(b).1 == j && self.decode(b).2 == d
            })
        };
        // A via up.
        if l + 1 < self.g.grids.len() {
            let (j, d) = (g.up_line[c as usize], g.up_coord[i as usize]);
            if j != NONE && d != NONE && !came_by(l + 1, j, d) {
                let r = self.region[l + 1];
                if j >= r.0 && j < r.1 && d >= r.2 && d < r.3 && usable(&self.g.grids[l + 1], j) {
                    let mut cost = self.prices.via + self.overhead(l, i, c, ke);
                    if !self.g.via_ok(node) {
                        cost += self.blocked_via();
                    }
                    cost += self.site(
                        l,
                        self.prices.via,
                        marks.via_short[node],
                        marks.via_space[node],
                        self.extra.via(node),
                    );
                    cost += self.gap(marks.via_gap[node]);
                    cost += self.cut_pair(marks.cut_at(node));
                    cost += run
                        .as_ref()
                        .map_or(0, |r| self.hop(l, r, Some(Second::Via(l + 1))));
                    cost += self.pad_end(node, cls, Leave::Via(true));
                    if !self.in_guide(l + 1, j, d) {
                        cost += self.prices.off_guide_via;
                    }
                    let up = &self.g.grids[l + 1];
                    let h = self.h_at(l + 1, up.pos_line[j as usize], up.pos_coord[d as usize]);
                    f(
                        self.state(l + 1, j, d, self.after_via(l + 1), CLS_UP),
                        cost,
                        h,
                    );
                }
            }
        }
        // A via down.
        if l > 0 {
            let (j, d) = (g.dn_line[c as usize], g.dn_coord[i as usize]);
            if j != NONE && d != NONE && !came_by(l - 1, j, d) {
                let r = self.region[l - 1];
                if j >= r.0 && j < r.1 && d >= r.2 && d < r.3 && usable(&self.g.grids[l - 1], j) {
                    let below = &self.g.grids[l - 1];
                    let site = below.node(j, d) as usize;
                    let mut cost = self.prices.via + self.overhead(l, i, c, ke);
                    if !self.g.via_ok(site) {
                        cost += self.blocked_via();
                    }
                    cost += self.site(
                        l,
                        self.prices.via,
                        marks.via_short[site],
                        marks.via_space[site],
                        self.extra.via(site),
                    );
                    cost += self.gap(marks.via_gap[site]);
                    cost += self.cut_pair(marks.cut_at(site));
                    cost += run
                        .as_ref()
                        .map_or(0, |r| self.hop(l, r, Some(Second::Via(l - 1))));
                    cost += self.pad_end(node, cls, Leave::Via(false));
                    if !self.in_guide(l - 1, j, d) {
                        cost += self.prices.off_guide_via;
                    }
                    let h = self.h_at(
                        l - 1,
                        below.pos_line[j as usize],
                        below.pos_coord[d as usize],
                    );
                    f(
                        self.state(l - 1, j, d, self.after_via(l - 1), CLS_DOWN),
                        cost,
                        h,
                    );
                }
            }
        }
        // Wrong-way steps to the neighbouring kept line, at the coordinates that have them.
        if let Some(k0) = g.ww_at.get(c as usize).copied().filter(|&k| k != NONE) {
            let nww = g.ww.len();
            let wm = &marks.ww[l];
            // A step at the coordinate of a terminal is for the nets that have one there.
            let taken = g.ww_priv[k0 as usize] && g.ww_own.binary_search(&(k0, self.me)).is_err();
            let mut across = |j: u32, site: usize| {
                if taken || !g.ww_has(site) || !usable(g, j) {
                    return;
                }
                let len = (g.pos_line[j as usize] - g.pos_line[i as usize]).unsigned_abs();
                let mut cost = len * self.prices.across;
                if !self.in_guide(l, j, c) {
                    cost += cost * self.prices.outside;
                }
                cost += self.site(
                    l,
                    len,
                    wm.short[site],
                    wm.space[site],
                    self.extra.across(l, site),
                );
                cost += self.gap(wm.gap[site]);
                // A jog after a via or a pad ends the first pad against the wire it makes: the
                // notch is priced here, and not again at the via that follows.
                if let Some(r) = &run
                    && matches!(r.landing, Landing::Via(_) | Landing::Access(_))
                    && r.n < r.pts.len()
                {
                    let mut moved_run = *r;
                    moved_run.pts.copy_within(0..r.n, 1);
                    moved_run.pts[0] = (j, c);
                    moved_run.n += 1;
                    cost += self.hop(l, &moved_run, None);
                }
                // The metal goes on, so the step counts to the minimum area. A turn starts a short
                // run like a via does: a via that follows it is priced, and the area comes from
                // the run the node reads.
                let tk = if g.h != NONE {
                    g.h
                } else if last_area == 0 {
                    0
                } else {
                    let jog = (g.lines[j as usize] - g.lines[i as usize]).abs();
                    (ke as i32 + jog / g.q).min(last_area) as u32
                };
                let h = self.h_at(l, g.pos_line[j as usize], g.pos_coord[c as usize]);
                f(self.state(l, j, c, tk, CLS_START), cost, h);
            };
            if i + 1 < r_i1 {
                across(i + 1, i as usize * nww + k0 as usize);
            }
            if i > r_i0 {
                across(i - 1, (i - 1) as usize * nww + k0 as usize);
            }
        }
    }
}

/// The working state of one window.
pub(super) struct Router<'a> {
    pub kit: &'a Kit<'a>,
    pub input: &'a DetailedInput,
    pub graph: WindowGraph,
    pub prices: Prices,
    pub rect: Rect,
}

/// A terminal with a fixed point: layer, point, the pin when it is one, and the search terminal.
pub(super) type FixedTerm = (u8, Point, Option<u32>, Term);

/// A terminal of a piece: the nodes where it is reached (one for a pin or a crossing the other
/// window fixed, the tracks of a panel for a free crossing).
#[derive(Clone, Debug, Default)]
pub(super) struct Term {
    pub nodes: Vec<u32>,
    /// Stopping there takes the area price.
    pub pad: bool,
    /// The crossing it is, when the point is for this window to choose.
    pub free: Option<u32>,
    /// What a free crossing costs per node: the distance from where the pins of the net are, so
    /// that the windows of a long wire choose one track without knowing each other.
    pub price: Vec<u32>,
    /// The pin (an index into the terminals of the net) when the nodes are its access points
    /// and the route ends at one of them; the other fields below are per node.
    pub pin: Option<u32>,
    /// The index of the point of each node: 0 is the preferred one.
    pub idx: Vec<u16>,
    /// Stopping at the node takes the area price.
    pub pads: Vec<bool>,
    /// The point of each node.
    pub pts: Vec<Terminal>,
    /// Per node the price of the markers over the shapes of the access via at its point (the
    /// pad and cut pieces of its own via, off-grid points included); empty for none.
    pub marked: Vec<u32>,
}

impl Router<'_> {
    fn layer_rect(&self, l: usize, a: Point, b: Point) -> Rect {
        let hw = self.kit.layers[l].width / 2;
        Rect {
            lo: Point {
                x: a.x.min(b.x) - hw,
                y: a.y.min(b.y) - hw,
            },
            hi: Point {
                x: a.x.max(b.x) + hw,
                y: a.y.max(b.y) + hw,
            },
        }
    }

    fn mark_wire(&mut self, l: usize, a: Point, b: Point, me: u32) {
        let r = self.layer_rect(l, a, b);
        let kit = self.kit;
        self.graph.mark_metal(kit, l, r, me);
    }

    fn mark_pair_via(&mut self, l: usize, at: Point, me: u32) {
        let kit = self.kit;
        let p = kit.pairs[l];
        self.graph.mark_metal(kit, l, moved(p.bottom, at), me);
        self.graph.mark_metal(kit, l + 1, moved(p.top, at), me);
        self.graph.mark_cut(kit, l, moved(p.cut, at), me);
    }
}

/// `r` about `at`.
#[must_use]
pub(super) fn moved(r: Rect, at: Point) -> Rect {
    Rect {
        lo: Point {
            x: r.lo.x + at.x,
            y: r.lo.y + at.y,
        },
        hi: Point {
            x: r.hi.x + at.x,
            y: r.hi.y + at.y,
        },
    }
}

/// The rectangle `r` grown by `m`.
pub(super) fn grown(r: Rect, m: i32) -> Rect {
    Rect {
        lo: Point {
            x: r.lo.x - m,
            y: r.lo.y - m,
        },
        hi: Point {
            x: r.hi.x + m,
            y: r.hi.y + m,
        },
    }
}

pub(super) fn touches(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

/// Whether the same-net gap mark `m` may be metal of net `me`: its own, or a mark of several
/// owners (`MANY`, `FIXED`). The metal of a net outside a repair clip (`HELD`) is another net's.
fn reads_as_own(m: u32, me: u32) -> bool {
    is_own(m, me) || m == MANY || m == FIXED
}

/// The price of a conflict with the mark `m` for net `me`: none for the net's own metal, `fixed`
/// times `price` (in units of `FIXED_ONE`) for a shape that is no net (a pin of another net, an
/// obstruction), `price` once for the metal of a net or of several nets, and `block` more for a
/// mark that blocks (supply wiring of another net, an obstruction) when it is a short mark.
fn fixed_cost(m: u32, me: u32, price: u64, fixed: u64, block: u64) -> u64 {
    if m == EMPTY || is_own(m, me) {
        0
    } else if is_block(m) {
        price.saturating_mul(fixed) / FIXED_ONE + block
    } else if is_fixed(m) {
        price.saturating_mul(fixed) / FIXED_ONE
    } else {
        price
    }
}

/// Marks what the polygons of `engine` within `q` do to the graph: every maximal rectangle of a
/// routing layer and of the cut layer above it, with its owner.
///
/// With `movable` (net ids, sorted) a net that is not in it is `HELD`: the nets of a repair
/// clip that cannot be routed again there cost the routed price and are never named. Owners that
/// are no net (obstructions, blockages, pins no net owns) are `FIXED`. Connected pins and supply
/// wiring are owned by a net, so they are that net's mark (`HELD` outside the movable nets).
pub(super) fn mark_engine(
    graph: &mut WindowGraph,
    kit: &Kit<'_>,
    engine: &Engine,
    q: Rect,
    movable: Option<&[u32]>,
) {
    // What a polygon is to a net other than its own: supply wiring is blocked (as in the
    // reference), a pin (a fixed shape of a net) is priced as a fixed shape, other metal as the
    // metal of a net. Cached per polygon.
    let mut kinds: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut mark = |p: u32| -> u32 {
        *kinds.entry(p).or_insert_with(|| {
            let poly = &engine.polys[p as usize];
            let n = match poly.owner {
                Owner::Net(n) => n,
                Owner::Obstruction(_) | Owner::Blockage(_) => return OBSTRUCT,
                _ => return FIXED,
            };
            let class = |c: Class| {
                poly.shapes
                    .iter()
                    .any(|&s| engine.shapes[s as usize].class == c)
            };
            let member = movable.is_none_or(|m| m.binary_search(&n).is_ok());
            if class(Class::Special) {
                // A supply segment is blocked for every other net.
                supply_mark(n)
            } else if class(Class::SpecialVia) || class(Class::Fixed) {
                // A supply via and a pin only cost the fixed shape price.
                if member { pin_mark(n) } else { FIXED }
            } else if member {
                n
            } else {
                HELD
            }
        })
    };
    for (l, info) in kit.layers.iter().enumerate() {
        for (p, _, piece) in engine.maxrects(info.lib, q) {
            let owner = mark(p);
            graph.mark_metal(kit, l, piece.rect, owner);
        }
        if let Some(pair) = kit.pairs.get(l) {
            for (p, _, piece) in engine.maxrects(pair.cut_lib, q) {
                let owner = mark(p);
                graph.mark_cut(kit, l, piece.rect, owner);
            }
        }
    }
}

/// What a window reads besides its own pieces.
pub(super) struct Context<'a> {
    /// The shapes of the preferred vias that earlier windows released (sorted), which the engine
    /// of the window and the queue of its pieces leave out.
    pub released: &'a [Shape],
    /// The fixed shapes and the access vias.
    pub store: &'a Store,
    /// The local engine of the polygons around the window (`Store::local_engine(reach)`).
    pub local: &'a Engine,
    /// The window grown by the halo: the cover of `local`, and where the marks read.
    pub reach: Rect,
    /// The results of the earlier windows within reach.
    pub earlier: Vec<&'a WindowOut>,
    /// All crossings by index.
    pub crossings: &'a [Crossing],
}

/// Routes the pieces of window `w`.
#[allow(
    clippy::too_many_lines,
    reason = "the build, the marks and the nets in order"
)]
pub(super) fn route_window(
    kit: &Kit<'_>,
    input: &DetailedInput,
    options: &DetailedOptions,
    w: &Window,
    pieces: &[Piece],
    cx: &Context<'_>,
) -> WindowOut {
    let nl = kit.layers.len();
    let size = (
        usize::from(w.hi.0 - w.lo.0) + 1,
        usize::from(w.hi.1 - w.lo.1) + 1,
    );
    // The other access points of each pin of each piece that lie in the window.
    let mut alt_points = 0u64;
    let cands: Vec<Vec<Vec<Terminal>>> = pieces
        .iter()
        .map(|p| {
            let net = &input.nets[p.net as usize];
            p.pins
                .iter()
                .map(|&ti| {
                    let mut out = Vec::new();
                    if options.access_points
                        && let Some(alts) = net.alts.get(ti as usize)
                    {
                        for a in alts {
                            let r = w.rect;
                            if a.at.x < r.lo.x
                                || a.at.x >= r.hi.x
                                || a.at.y < r.lo.y
                                || a.at.y >= r.hi.y
                            {
                                continue;
                            }
                            out.push(*a);
                        }
                    }
                    out
                })
                .collect()
        })
        .collect();
    // What the nets use.
    let mut uses: Vec<LayerUse> = kit
        .layers
        .iter()
        .map(|i| LayerUse {
            used: vec![false; if i.horizontal { size.1 } else { size.0 }],
            forced: Vec::new(),
            coords: Vec::new(),
        })
        .collect();
    for p in pieces {
        use_cells(
            kit,
            &mut uses,
            w.lo,
            w.hi,
            &p.cells,
            options.margin as usize,
        );
    }
    for (k, p) in pieces.iter().enumerate() {
        let net = &input.nets[p.net as usize];
        for (pi, &t) in p.pins.iter().enumerate() {
            let t = &net.terminals[t as usize];
            force_point(kit, &mut uses, usize::from(t.layer), t.at);
            // Every other point is a grid line of its own as well.
            for a in &cands[k][pi] {
                force_point(kit, &mut uses, usize::from(a.layer), a.at);
            }
        }
        for &c in &p.crosses {
            if let Some((l, at)) = fixed_cross(cx, c) {
                let horizontal = kit.layers[usize::from(l)].horizontal;
                uses[usize::from(l)]
                    .forced
                    .push(if horizontal { at.y } else { at.x });
            }
        }
    }
    let mut graph = WindowGraph::build(kit, w.rect, w.lo, size, &uses);
    if graph.too_large {
        // The split ended above the bound of a window: every net of it is reported as open.
        return WindowOut {
            nets: pieces.iter().map(|p| p.net).collect(),
            ends: vec![(0, 0); pieces.len()],
            failed: pieces.iter().map(|p| p.net).collect(),
            too_large: true,
            ..WindowOut::default()
        };
    }
    drop(uses);
    // The nodes of the terminals.
    let mut terms: Vec<Vec<Term>> = Vec::with_capacity(pieces.len());
    // The terminals with a fixed point, for the queue of the window.
    let mut fixed_terms: Vec<Vec<FixedTerm>> = Vec::new();
    let prices = Prices::of(options);
    let mut off_grid: Vec<(u32, u32)> = Vec::new();
    let mut off_grid_alt = 0u64;
    for (k, p) in pieces.iter().enumerate() {
        let net = &input.nets[p.net as usize];
        let mut v: Vec<Term> = Vec::with_capacity(p.pins.len() + p.crosses.len());
        let mut fx: Vec<(u8, Point, Option<u32>, Term)> = Vec::new();
        for (pi, &ti) in p.pins.iter().enumerate() {
            let term_index = ti;
            let t = &net.terminals[ti as usize];
            if let Some(node) = graph.terminal(kit, usize::from(t.layer), t.at, net.id) {
                forbid_planar(&mut graph, kit, t);
                if !on_tracks(kit, t) {
                    off_grid.push((p.net, ti));
                }
                let mut term = Term {
                    nodes: vec![node],
                    pad: t.via.is_some(),
                    free: None,
                    price: vec![0],
                    ..Term::default()
                };
                // The other points of the pin: the route ends at the best of the set.
                let alts = &cands[k][pi];
                if !alts.is_empty() {
                    term.pin = Some(term_index);
                    term.idx = vec![0];
                    term.pads = vec![t.via.is_some()];
                    term.pts = vec![*t];
                    for (a, alt) in alts.iter().enumerate() {
                        // A crossing of the graph: the lines of the point are in the window.
                        let Some(n) = graph.grid_node(kit, usize::from(alt.layer), alt.at) else {
                            continue;
                        };
                        if term.nodes.contains(&n) {
                            continue;
                        }
                        forbid_planar(&mut graph, kit, alt);
                        alt_points += 1;
                        term.nodes.push(n);
                        term.price.push(prices.access as u32);
                        term.idx.push(a as u16 + 1);
                        term.pads.push(alt.via.is_some());
                        term.pts.push(*alt);
                    }
                }
                if !on_tracks(kit, t) && term.nodes.len() > 1 {
                    off_grid_alt += 1;
                }
                fx.push((t.layer, t.at, Some(term_index), term.clone()));
                v.push(term);
            }
        }
        for &c in &p.crosses {
            if let Some((l, at)) = fixed_cross(cx, c) {
                if let Some(node) = graph.terminal(kit, usize::from(l), at, net.id) {
                    let term = Term {
                        nodes: vec![node],
                        pad: false,
                        free: None,
                        price: vec![0],
                        ..Term::default()
                    };
                    fx.push((l, at, None, term.clone()));
                    v.push(term);
                }
                continue;
            }
            // The tracks of the panel at the edge are all stops, and no other line: a line made
            // for the access point of a pin is that pin's, and a crossing that ends on it would
            // hand the line to the next window.
            let x = cx.crossings[c as usize];
            let l = usize::from(x.layer);
            let horizontal = kit.layers[l].horizontal;
            let (edge, panel) = if horizontal {
                (kit.xs[usize::from(x.at) + 1], kit.ys)
            } else {
                (kit.ys[usize::from(x.at) + 1], kit.xs)
            };
            let (lo, hi) = (panel[usize::from(x.line)], panel[usize::from(x.line) + 1]);
            let wish = if horizontal { p.wish.y } else { p.wish.x };
            // The lines of the net's own terminals on the layer are stops too.
            let own: Vec<i32> = p
                .pins
                .iter()
                .flat_map(|&ti| {
                    let t = &net.terminals[ti as usize];
                    std::iter::once(t).chain(net.alts.get(ti as usize).into_iter().flatten())
                })
                .filter(|t| usize::from(t.layer) == l)
                .map(|t| if horizontal { t.at.y } else { t.at.x })
                .collect();
            let (nodes, price) = crossing_stops(kit, &graph, l, (edge, lo, hi), wish, &own);
            v.push(Term {
                nodes,
                pad: false,
                free: Some(c),
                price,
                ..Term::default()
            });
        }
        terms.push(v);
        fixed_terms.push(fx);
    }
    for (k, p) in pieces.iter().enumerate() {
        let net = &input.nets[p.net as usize];
        for (pi, &ti) in p.pins.iter().enumerate() {
            let t = &net.terminals[ti as usize];
            graph.own_point(kit, usize::from(t.layer), t.at, net.id);
            for a in &cands[k][pi] {
                graph.own_point(kit, usize::from(a.layer), a.at, net.id);
            }
        }
    }
    graph.finish(kit);
    // Marks of what is already there: fixed shapes and access vias, then the earlier windows and
    // the crossings. The order does not change a mark.
    let q = cx.reach;
    mark_engine(&mut graph, kit, cx.local, q, None);
    debug_assert!(
        cx.local.escaped().is_empty(),
        "a mark read beyond the cover of the window engine"
    );
    for e in &cx.earlier {
        let mut wire = 0usize;
        let mut via = 0usize;
        for (k, &net) in e.nets.iter().enumerate() {
            let id = input.nets[net as usize].id;
            let (we, ve) = e.ends[k];
            for r in &e.wires[wire..we as usize] {
                let l = usize::from(r.layer);
                let rect = {
                    let hw = kit.layers[l].width / 2;
                    Rect {
                        lo: Point {
                            x: r.a.x.min(r.b.x) - hw,
                            y: r.a.y.min(r.b.y) - hw,
                        },
                        hi: Point {
                            x: r.a.x.max(r.b.x) + hw,
                            y: r.a.y.max(r.b.y) + hw,
                        },
                    }
                };
                if touches(rect, q) {
                    graph.mark_metal(kit, l, rect, id);
                }
            }
            for r in &e.vias[via..ve as usize] {
                let v = &input.vias[r.via as usize];
                let Some(l) = kit.layers.iter().position(|i| i.lib == v.bottom) else {
                    continue;
                };
                if !touches(grown(q, 1), moved(kit.pairs[l].bottom, r.at)) {
                    continue;
                }
                let p = kit.pairs[l];
                graph.mark_metal(kit, l, moved(p.bottom, r.at), id);
                graph.mark_metal(kit, l + 1, moved(p.top, r.at), id);
                graph.mark_cut(kit, l, moved(p.cut, r.at), id);
            }
            wire = we as usize;
            via = ve as usize;
        }
        // The pads of the access vias an earlier window chose at other points.
        for c in &e.chosen {
            if let Some(v) = c.at.via
                && let Some(r) = via_pad(input, v, kit.layers[usize::from(c.at.layer)].lib, c.at.at)
                && touches(q, r)
            {
                graph.mark_metal(
                    kit,
                    usize::from(c.at.layer),
                    r,
                    input.nets[c.net as usize].id,
                );
            }
        }
    }
    off_grid.sort_unstable();
    let mut out = WindowOut {
        off_grid,
        off_grid_alt,
        alt_points,
        nodes: u64::from(graph.n_nodes),
        states: u64::from(graph.n_states),
        ..WindowOut::default()
    };
    let nodes = out.nodes as usize;
    let states = out.states as usize;
    let mut search = Search::new(nodes, states, nl, size, options.margin as u16);
    let pops0 = search.work.pops;
    let base = graph.marks.clone();
    let base_bytes = base.bytes();
    let mut router = Router {
        kit,
        input,
        graph,
        prices: Prices::of(options),
        rect: w.rect,
    };
    let mut routes: Vec<PieceRoute> = (0..pieces.len()).map(|_| PieceRoute::default()).collect();
    let none = Extra::default();
    // The access vias other pins took at points other than their preferred ones: this window's
    // and those of the earlier windows within reach.
    let mut taken = Taken::new(kit);
    for c in cx.earlier.iter().flat_map(|e| e.chosen.iter()) {
        taken.push(input.nets[c.net as usize].id, c.at);
    }
    let mut first = super::repair::FirstPass::new(kit, input, w, pieces, &fixed_terms, cx);
    for k in route_order(input, pieces, &terms) {
        let p = &pieces[k];
        // The box of the piece and the window.
        let m = search.margin;
        let bx = Rect {
            lo: Point {
                x: kit.xs[usize::from(p.lo.0.saturating_sub(m).max(w.lo.0))],
                y: kit.ys[usize::from(p.lo.1.saturating_sub(m).max(w.lo.1))],
            },
            hi: Point {
                x: kit.xs[usize::from(p.hi.0.saturating_add(m).min(w.hi.0)) + 1],
                y: kit.ys[usize::from(p.hi.1.saturating_add(m).min(w.hi.1)) + 1],
            },
        };
        routes[k] = grow_tree(
            &mut router,
            w.lo,
            p.net,
            &p.cells,
            bx,
            &terms[k],
            &none,
            &mut search,
            &|pin, alt| {
                let net = &input.nets[p.net as usize];
                via_clean(cx, kit, input, net.id, &net.terminals[pin as usize], alt)
                    && !clashes(cx, kit, input, net.id, &taken, alt)
            },
        );
        let id = input.nets[p.net as usize].id;
        let r = &routes[k];
        out.alt_rejected += r.rejected;
        for &(pin, at) in &r.picked {
            taken.push(id, at);
            out.chosen.push(Pick {
                net: p.net,
                pin,
                at,
            });
        }
        // The minimum area, then the first route is checked among the others.
        let net = &input.nets[p.net as usize];
        let r = &mut routes[k];
        let mut fixed: Vec<(u8, Point)> = Vec::new();
        for &c in &p.crosses {
            if let Some(x) =
                fixed_cross(cx, c).or_else(|| r.cross.iter().find(|x| x.0 == c).map(|x| (x.1, x.2)))
            {
                fixed.push(x);
            }
        }
        out.extended += fix_min_area(
            &mut router,
            net,
            &p.pins,
            &r.picked,
            &fixed,
            &mut r.wires,
            &r.vias,
        );
        if let Some(f) = first.as_mut() {
            let mut vias = r.vias.clone();
            for (_, t) in super::repair::piece_access(input, p.net, &terms[k], &r.picked) {
                if let Some(v) = t.via {
                    vias.push(RoutedVia { via: v, at: t.at });
                }
            }
            f.routed(kit, input, k, &r.wires, &vias);
        }
    }
    // The output in the order of the pieces.
    for (k, p) in pieces.iter().enumerate() {
        let r = &routes[k];
        if r.failed {
            out.failed.push(p.net);
        }
        out.searches += r.searches;
        out.cross.extend(r.cross.iter().copied());
        out.wires.extend_from_slice(&r.wires);
        out.vias.extend_from_slice(&r.vias);
        out.nets.push(p.net);
        out.ends
            .push((out.wires.len() as u32, out.vias.len() as u32));
    }
    out.cross.sort_unstable_by_key(|x| x.0);
    out.cross.dedup_by_key(|x| x.0);
    let failed: Vec<bool> = routes.iter().map(|r| r.failed).collect();
    super::repair::first_pass_queue(
        options,
        w,
        pieces,
        &fixed_terms,
        &failed,
        &mut router,
        &mut search,
        &base,
        &mut out,
        first,
    );
    out.pops = search.work.pops - pops0;
    let (track, line) = router.graph.node_split();
    out.ctr = std::mem::take(&mut search.ctr);
    out.ctr.graph(out.nodes, track, line, out.states);
    out.ctr.marks_bytes.add(router.graph.marks.bytes());
    out.ctr.base_bytes.add(base_bytes);
    out.ctr.tables_bytes.add(search.table_bytes());
    out.ctr.record_bytes.add(search.work.record_bytes());
    out
}

/// The order in which a window routes its pieces the first time: the order of the first iteration
/// of the reference, which routes every net of a clip from nothing, by the number of terminals
/// in the clip, then the area of the box of its pins, then the net id (`mazeIterInit_sortRerouteNets`
/// at its first iteration; the priorities it reads first are all equal there). A piece that only
/// passes through has no pin, so a box of area 0. The result holds piece indexes.
fn route_order(input: &DetailedInput, pieces: &[Piece], terms: &[Vec<Term>]) -> Vec<usize> {
    let key = |k: usize| {
        let p = &pieces[k];
        let net = &input.nets[p.net as usize];
        let mut at = p.pins.iter().map(|&t| net.terminals[t as usize].at);
        let area = at.next().map_or(0, |a| {
            let (mut lo, mut hi) = (a, a);
            for b in at {
                lo = Point {
                    x: lo.x.min(b.x),
                    y: lo.y.min(b.y),
                };
                hi = Point {
                    x: hi.x.max(b.x),
                    y: hi.y.max(b.y),
                };
            }
            i64::from(hi.x - lo.x) * i64::from(hi.y - lo.y)
        });
        (terms[k].len(), area, net.id)
    };
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by_key(|&k| (key(k), k));
    order
}

/// Keeps the tracks the guide `cells` (layer, column, row) of a net needs in the window of
/// `GCell`s `lo..=hi`: the panels of a cell with `margin` on its layer and the layers two up and
/// down, and the crossing tracks with `margin` on the layers next to it. Cells outside the window
/// are left out.
pub(super) fn use_cells(
    kit: &Kit<'_>,
    uses: &mut [LayerUse],
    lo: (u16, u16),
    hi: (u16, u16),
    cells: &[(u8, u16, u16)],
    margin: usize,
) {
    for &(l, x, y) in cells {
        if x < lo.0 || y < lo.1 || x > hi.0 || y > hi.1 {
            continue;
        }
        let l = usize::from(l);
        let line = if kit.layers[l].horizontal {
            usize::from(y - lo.1)
        } else {
            usize::from(x - lo.0)
        };
        // The guide with the margin, on its layer and the same panels on the layers two up
        // and down (same direction), which keep spare tracks reachable through a via.
        for o in [l.checked_sub(2), Some(l), Some(l + 2)]
            .into_iter()
            .flatten()
        {
            let Some(u) = uses.get_mut(o) else { continue };
            let top = (line + margin).min(u.used.len() - 1);
            for k in line.saturating_sub(margin)..=top {
                u.used[k] = true;
            }
        }
        // The other direction at the layers around it: any track that crosses the guide.
        for o in [l.checked_sub(1), Some(l + 1)].into_iter().flatten() {
            let Some(u) = uses.get_mut(o) else { continue };
            let cross = if kit.layers[l].horizontal {
                usize::from(x - lo.0)
            } else {
                usize::from(y - lo.1)
            };
            let top = (cross + margin).min(u.used.len() - 1);
            for k in cross.saturating_sub(margin)..=top {
                u.used[k] = true;
            }
        }
    }
}

/// The stops of a free crossing at `edge` of layer `l`, for the panel `lo..hi`: the tracks of the
/// panel and the lines `own` of the net's own terminals, no other line, each with the distance of
/// its line from `wish` as its price. A line made for the access point of another net's pin is
/// that pin's, and a crossing that ended on it would hand the line to the next window.
pub(super) fn crossing_stops(
    kit: &Kit<'_>,
    graph: &WindowGraph,
    l: usize,
    (edge, lo, hi): (i32, i32, i32),
    wish: i32,
    own: &[i32],
) -> (Vec<u32>, Vec<u32>) {
    let g = &graph.grids[l];
    let (mut nodes, mut price) = (Vec::new(), Vec::new());
    if let Ok(e) = g.coords.binary_search(&edge) {
        let i0 = g.lines.partition_point(|&t| t < lo);
        let i1 = g.lines.partition_point(|&t| t < hi);
        for i in i0..i1 {
            if kit.layers[l].tracks.binary_search(&g.lines[i]).is_ok() || own.contains(&g.lines[i])
            {
                nodes.push(g.node(i as u32, e as u32));
                price.push((kit.pos(g.lines[i]) - kit.pos(wish)).unsigned_abs() as u32);
            }
        }
    }
    (nodes, price)
}

/// Keeps the lines of an access point `at` of layer `l` in the window `rect`, as
/// `initTrackCoords_pin` does `[@tritonroute21]`: the point's own line across the wires of its
/// layer (the track or not), its coordinate along them as a line of the layer above, and its
/// coordinate on the layer below when it is a track there. The point is then a crossing, and a
/// wire runs on its own line with every mark and price of a track.
pub(super) fn force_point(kit: &Kit<'_>, uses: &mut [LayerUse], l: usize, at: Point) {
    let (a, b) = if kit.layers[l].horizontal {
        (at.y, at.x)
    } else {
        (at.x, at.y)
    };
    uses[l].forced.push(a);
    // The layer that holds the coordinate along the wires as a line: the one above, at the top the
    // one below. On a layer without wrong-way steps that line is no way across, so it is not
    // built: the point keeps the coordinate on its own layer only.
    let next = if l + 1 < kit.layers.len() {
        Some(l + 1)
    } else {
        l.checked_sub(1)
    };
    if let Some(o) = next {
        if kit.layers[o].wrong_way {
            uses[o].forced.push(b);
        } else {
            uses[l].coords.push(b);
        }
    }
    if let Some(o) = l.checked_sub(1)
        && kit.layers[o].tracks.binary_search(&b).is_ok()
    {
        uses[o].forced.push(b);
    }
}

/// The point the other window chose at crossing `c`, when it has run.
fn fixed_cross(cx: &Context<'_>, c: u32) -> Option<(u8, Point)> {
    for e in &cx.earlier {
        if let Ok(k) = e.cross.binary_search_by_key(&c, |x| x.0) {
            return Some((e.cross[k].1, e.cross[k].2));
        }
    }
    None
}

/// The route of one piece in this window.
#[derive(Clone, Debug, Default)]
pub(super) struct PieceRoute {
    pub wires: Vec<RoutedWire>,
    pub vias: Vec<RoutedVia>,
    /// Some search found no path.
    pub failed: bool,
    /// The points it chose at free crossings.
    pub cross: Vec<(u32, u8, Point)>,
    /// The searches.
    pub searches: u64,
    /// The points other than the preferred one the pins ended at: pin, point.
    pub picked: Vec<(u32, Terminal)>,
    /// The points a search ended at whose via broke a rule against the shapes around it.
    pub rejected: u64,
}

/// The search memories not in use. A window takes one and gives it back when its `Search` is
/// dropped, so it does not allocate and clear its records. What they hold never reaches a result
/// (epochs separate the searches). A memory has the size of the largest window it served and at
/// most one per running window exists, so the peak is the threads times the largest window during
/// the step; [`Release`] empties the pool when the step ends, so nothing stays after it.
pub(super) struct Pool(std::sync::Mutex<Vec<SearchWork>>);

impl Pool {
    const fn new() -> Pool {
        Pool(std::sync::Mutex::new(Vec::new()))
    }

    fn take(&self) -> SearchWork {
        self.0
            .lock()
            .map_or_else(|e| e.into_inner().pop(), |mut v| v.pop())
            .unwrap_or_default()
    }

    fn give(&self, work: SearchWork) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(work);
    }

    fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

static POOL: Pool = Pool::new();

/// Empties a pool when dropped, on every way out of a step.
pub(super) struct Release<'a>(&'a Pool);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.0.clear();
    }
}

/// The guard that empties the search memories of this pass when the step ends.
pub(super) fn release_at_end() -> Release<'static> {
    Release(&POOL)
}

impl Drop for Search {
    fn drop(&mut self) {
        POOL.give(std::mem::take(&mut self.work));
    }
}

/// The working memory of the searches of a window.
pub(super) struct Search {
    work: SearchWork,
    target: Vec<u32>,
    /// Per node what stopping there costs, when the target epoch is current.
    price: Vec<u32>,
    pad: Vec<bool>,
    pad_at: Vec<u32>,
    pad_rects: Vec<[Option<Rect>; 2]>,
    roots: Vec<[Option<Rect>; 2]>,
    /// The nodes of `roots`, to clear `root_at` for them.
    root_nodes: Vec<u32>,
    root_at: Vec<u32>,
    guide: Vec<bool>,
    in_tree: Vec<u32>,
    epoch: u32,
    region: Vec<(u32, u32, u32, u32)>,
    tree: Vec<u32>,
    path: Vec<u32>,
    states: usize,
    size: (usize, usize),
    margin: u16,
    /// What the searches of the window did.
    pub(super) ctr: Counters,
}

impl Search {
    /// The bytes of the search records the work holds.
    pub(super) fn record_bytes(&self) -> u64 {
        self.work.record_bytes()
    }

    /// The bytes of the node tables and the guide flags.
    pub(super) fn table_bytes(&self) -> u64 {
        (self.target.capacity() * 4
            + self.price.capacity() * 4
            + self.pad.capacity()
            + self.pad_at.capacity() * 4
            + self.root_at.capacity() * 4
            + self.in_tree.capacity() * 4
            + self.guide.capacity()) as u64
    }

    /// The memory of a window of `nodes` nodes and `states` search states over `layers` layers
    /// and `size` `GCell`s.
    pub(super) fn new(
        nodes: usize,
        states: usize,
        layers: usize,
        size: (usize, usize),
        margin: u16,
    ) -> Search {
        Search {
            work: POOL.take(),
            target: vec![0; nodes],
            price: vec![0; nodes],
            pad: vec![false; nodes],
            pad_at: vec![0; nodes],
            pad_rects: Vec::new(),
            roots: Vec::new(),
            root_nodes: Vec::new(),
            root_at: vec![0; nodes],
            guide: vec![false; layers * size.0 * size.1],
            in_tree: vec![0; nodes],
            epoch: 0,
            region: vec![(0, 0, 0, 0); layers],
            tree: Vec::new(),
            path: Vec::new(),
            states,
            size,
            margin,
            ctr: Counters::default(),
        }
    }
}

/// Marks the shapes of a route.
pub(super) fn mark_route(router: &mut Router<'_>, r: &PieceRoute, me: u32) {
    for x in &r.wires {
        router.mark_wire(usize::from(x.layer), x.a, x.b, me);
    }
    for x in &r.vias {
        let lib = router.input.vias[x.via as usize].bottom;
        if let Some(l) = router.kit.layers.iter().position(|i| i.lib == lib) {
            router.mark_pair_via(l, x.at, me);
        }
    }
}

/// Grows the tree of net `net` over its terminals `t` inside the box `bx`, with the guide
/// `cells` (layer, column, row; those outside the window `lo`, size of `s`, are left out) and the
/// marker prices `extra`, and marks it.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "one tree growth from start to marks"
)]
pub(super) fn grow_tree(
    router: &mut Router<'_>,
    lo: (u16, u16),
    net: u32,
    cells: &[(u8, u16, u16)],
    bx: Rect,
    t: &[Term],
    extra: &Extra,
    s: &mut Search,
    valid: &dyn Fn(u32, &Terminal) -> bool,
) -> PieceRoute {
    let kit = router.kit;
    let me = router.input.nets[net as usize].id;
    let mut out = PieceRoute::default();
    let (nx, ny) = s.size;
    let inside = |x: u16, y: u16| {
        x >= lo.0 && y >= lo.1 && usize::from(x - lo.0) < nx && usize::from(y - lo.1) < ny
    };
    let cell = |l: u8, x: u16, y: u16| {
        (usize::from(l) * ny + usize::from(y - lo.1)) * nx + usize::from(x - lo.0)
    };
    for &(l, x, y) in cells {
        if inside(x, y) {
            s.guide[cell(l, x, y)] = true;
        }
    }
    for (l, r) in s.region.iter_mut().enumerate() {
        let g = &router.graph.grids[l];
        let (a0, a1, b0, b1) = if kit.layers[l].horizontal {
            (bx.lo.y, bx.hi.y, bx.lo.x, bx.hi.x)
        } else {
            (bx.lo.x, bx.hi.x, bx.lo.y, bx.hi.y)
        };
        *r = (
            g.lines.partition_point(|&v| v < a0) as u32,
            g.lines.partition_point(|&v| v <= a1) as u32,
            g.coords.partition_point(|&v| v < b0) as u32,
            g.coords.partition_point(|&v| v <= b1) as u32,
        );
    }
    if t.iter().any(|x| x.nodes.is_empty()) {
        out.failed = true;
    } else if t.len() >= 2 {
        s.epoch += 1;
        let tree_epoch = s.epoch;
        let mut done = vec![false; t.len()];
        // The root: a pin or a fixed crossing if the piece has one. A free root is a set of start
        // nodes, and the one the first path leaves from is its point. A terminal that is not free
        // and has several nodes is a set of points joined already: all of them are the tree.
        // A pin with several access points is a set like a free crossing: the root starts at all
        // of them and keeps the one its first path leaves from.
        let fixed = |x: &Term| x.free.is_none() && x.pin.is_none();
        let root = t.iter().position(fixed).unwrap_or(0);
        s.tree.clear();
        done[root] = true;
        if fixed(&t[root]) {
            for &n in &t[root].nodes {
                if s.in_tree[n as usize] != tree_epoch {
                    s.tree.push(n);
                    s.in_tree[n as usize] = tree_epoch;
                }
            }
        }
        for x in t {
            if x.pin.is_some() {
                for (&n, &p) in x.nodes.iter().zip(&x.pads) {
                    s.pad[n as usize] = p;
                }
            } else if x.free.is_none() {
                s.pad[x.nodes[0] as usize] = x.pad;
            }
        }
        let root_pad = t[root].pad;
        let mut last = t[root].nodes[0];
        let mut first = true;
        // Points of a pin whose via broke a rule where the search ended at them.
        let mut banned: Vec<(usize, usize)> = Vec::new();
        let ring = ring_for(16 + router.prices.via + router.prices.short);
        loop {
            s.epoch += 1;
            let epoch = s.epoch;
            s.pad_rects.clear();
            // Terminals the tree reached already.
            for (k, x) in t.iter().enumerate() {
                if done[k] {
                    continue;
                }
                // A pin with several points is reached where a path ends, never where one passes
                // (it is picked when the path is accepted).
                if x.pin.is_some() {
                    continue;
                }
                if let Some(&n) = x
                    .nodes
                    .iter()
                    .find(|&&n| s.in_tree[n as usize] == tree_epoch)
                {
                    done[k] = true;
                    if let Some(c) = x.free {
                        let (l, at) = router.graph.point_of(kit, n);
                        out.cross.push((c, l, at));
                    } else {
                        for &m in &x.nodes {
                            if s.in_tree[m as usize] != tree_epoch {
                                s.in_tree[m as usize] = tree_epoch;
                                s.tree.push(m);
                            }
                        }
                    }
                }
            }
            let (lx, ly, _) = point_pos(router, last);
            // The aims: one per unconnected terminal, the nearest to the last connected first.
            let mut aims: Vec<(u64, Aim)> = Vec::new();
            let mut aim_nodes: Vec<Vec<u32>> = Vec::new();
            let multi = done.iter().filter(|&&d| !d).count() > 1;
            for (k, x) in t.iter().enumerate() {
                if done[k] {
                    continue;
                }
                let mut b = Aim {
                    x: (i64::MAX, i64::MIN),
                    y: (i64::MAX, i64::MIN),
                    layers: (i64::MAX, i64::MIN),
                    ..Aim::default()
                };
                // The nodes of the terminal as (line position, price), on the layer of the first.
                let mut cands: Vec<(i64, u64)> = Vec::new();
                let mut nodes: Vec<u32> = Vec::new();
                for (q, (&n, &c)) in x.nodes.iter().zip(&x.price).enumerate() {
                    if banned.contains(&(k, q)) {
                        continue;
                    }
                    s.target[n as usize] = epoch;
                    // A point of a pin set pays for the metal its pad would meet, and for the
                    // violations (and their history) over the shapes of its own access via.
                    let c = if x.pin.is_some() {
                        // The pad of the point the pin is at leaves with it when the path ends
                        // at another point, so it is no neighbour of that point.
                        let m = (pad_marks(router, me, n, x.idx.get(q).copied().unwrap_or(0) == 0)
                            + u64::from(x.marked.get(q).copied().unwrap_or(0)))
                        .min(u64::from(u32::MAX));
                        c.saturating_add(m as u32)
                    } else {
                        c
                    };
                    s.price[n as usize] = c;
                    if kit.hops {
                        s.pad_at[n as usize] = 0;
                        if let Some(r) = target_pad(router.input, kit, x, q) {
                            s.pad_rects.push(r);
                            s.pad_at[n as usize] = s.pad_rects.len() as u32;
                        }
                    }
                    let (ax, ay, al) = point_pos(router, n);
                    b.x = (b.x.0.min(ax), b.x.1.max(ax));
                    b.y = (b.y.0.min(ay), b.y.1.max(ay));
                    b.layers = (b.layers.0.min(al), b.layers.1.max(al));
                    let horizontal = kit.layers[al as usize].horizontal;
                    cands.push((if horizontal { ay } else { ax }, u64::from(c)));
                    nodes.push(n);
                }
                // The track change and the wish line of a terminal bound the stops at it only.
                if b.layers.0 == b.layers.1 && !cands.is_empty() {
                    let l = b.layers.0 as usize;
                    b.line_layer = Some(l);
                    b.lines = cands.iter().map(|x| x.0).collect();
                    b.lines.sort_unstable();
                    b.lines.dedup();
                    if x.free.is_some() {
                        b.wish = wish_of(&cands);
                    }
                }
                let d = |v: i64, lo: i64, hi: i64| (lo - v).max(v - hi).max(0).unsigned_abs();
                let dist = d(lx, b.x.0, b.x.1) + d(ly, b.y.0, b.y.1);
                aims.push((dist, b));
                aim_nodes.push(nodes);
            }
            if aims.is_empty() {
                break;
            }
            // The prices of the nodes are final now (a node of two terminals has the price of the
            // later one): the least price of a terminal is over what the search reads, and a wish
            // line holds only when every node has the price it was made from.
            for ((_, b), nodes) in aims.iter_mut().zip(&aim_nodes) {
                let cands_ok = b.wish.is_none()
                    || nodes.iter().all(|&n| {
                        let w = b.wish.unwrap_or(0);
                        let (ax, ay, al) = point_pos(router, n);
                        let p = if kit.layers[al as usize].horizontal {
                            ay
                        } else {
                            ax
                        };
                        u64::from(s.price[n as usize]) == (p - w).unsigned_abs()
                    });
                if !cands_ok {
                    b.wish = None;
                }
                // A wish line prices the stop already: the distance to it is the least price.
                b.min_price = if b.wish.is_some() {
                    0
                } else {
                    nodes
                        .iter()
                        .map(|&n| u64::from(s.price[n as usize]))
                        .min()
                        .unwrap_or(0)
                };
                if let (Some(w), Some(l)) = (b.wish.take(), b.line_layer) {
                    if kit.layers[l].horizontal {
                        b.wish_y = Some(w);
                    } else {
                        b.wish_x = Some(w);
                    }
                }
            }
            let (aim_box, more_aims) = combine_aims(aims);
            // The pads the first search starts from: the area counts from them, and the access
            // via of a point that is not in the shapes is the first via of the path.
            for &n in &s.root_nodes {
                s.root_at[n as usize] = 0;
            }
            s.roots.clear();
            s.root_nodes.clear();
            if kit.hops && first {
                let free_root = s.tree.is_empty();
                let starts: &[u32] = if free_root { &t[root].nodes } else { &s.tree };
                for (n, rects) in
                    root_pads(router.input, kit, &t[root], starts, free_root, root_pad)
                {
                    s.roots.push(rects);
                    s.root_nodes.push(n);
                    s.root_at[n as usize] = s.roots.len() as u32;
                }
            }
            let view = NetView {
                kit,
                g: &router.graph,
                me,
                prices: router.prices,
                aim: aim_box,
                more: more_aims,
                region: &s.region,
                guide: &s.guide,
                target: &s.target,
                epoch,
                pad: &s.pad,
                pad_at: &s.pad_at,
                pad_rects: &s.pad_rects,
                roots: &s.roots,
                root_at: &s.root_at,
                price: &s.price,
                extra,
                states: s.states,
                ring,
            };
            // Start states: the tree near the aim, at no cost. The first search starts at the
            // pad state of the root terminal, or at any track of a free root.
            // The choice of the start nodes is on the plain distance.
            let h_of = |n: u32| view.plain(view.state_of_node(n, 0));
            let free_root = s.tree.is_empty();
            let starts: &[u32] = if free_root { &t[root].nodes } else { &s.tree };
            // A banned point of the root is no start, and does not set the least heuristic.
            let usable = |k: usize| !(free_root && banned.contains(&(root, k)));
            let hmin = starts
                .iter()
                .enumerate()
                .filter(|&(k, _)| usable(k))
                .map(|(_, &n)| h_of(n))
                .min()
                .unwrap_or(0);
            let reach = SOURCE_SLACK * 16;
            let sources: Vec<(u32, u64)> = starts
                .iter()
                .enumerate()
                .filter(|&(k, &n)| h_of(n) <= hmin + reach && usable(k))
                .map(|(k, &n)| {
                    let pad_here = if free_root && t[root].pin.is_some() {
                        t[root].pads[k]
                    } else {
                        root_pad
                    };
                    let start = view.source_state(n, first && pad_here);
                    let c = if free_root {
                        u64::from(t[root].price[k])
                    } else {
                        0
                    };
                    (start, c)
                })
                .collect();
            let was_first = first;
            first = false;
            out.searches += 1;
            let (pops0, pushes0) = (s.work.pops, s.work.pushes);
            let found = s.work.run(&view, sources);
            let boxed: u64 = (0..view.g.grids.len())
                .map(|l| {
                    let (i0, i1, c0, c1) = view.region[l];
                    u64::from(i1.saturating_sub(i0))
                        * u64::from(c1.saturating_sub(c0))
                        * u64::from(view.g.grids[l].k)
                })
                .sum();
            s.ctr.search(
                s.work.pops - pops0,
                s.work.pushes - pushes0,
                boxed,
                s.states as u64,
                multi,
            );
            let Some(found) = found else {
                out.failed = true;
                break;
            };
            // The path back to the tree.
            s.path.clear();
            let mut v = found.node;
            loop {
                s.path.push(view.node_of_state(v));
                match s.work.parent(v) {
                    Some(q) => v = q,
                    None => break,
                }
            }
            let reached = view.node_of_state(found.node);
            // A point of a pin set where the path starts or ends keeps its via: the via must
            // break no rule against the shapes around it.
            let mut bad: Vec<(usize, usize)> = Vec::new();
            for n in [
                Some(reached),
                s.tree.is_empty().then(|| s.path.last().copied()).flatten(),
            ]
            .into_iter()
            .flatten()
            {
                for (ti, x) in t.iter().enumerate() {
                    let Some(pin) = x.pin else { continue };
                    // A point banned before that the search reaches again is taken as it is: it
                    // belongs to another terminal too.
                    if let Some(q) = x.nodes.iter().position(|&m| m == n)
                        && x.idx[q] > 0
                        && !banned.contains(&(ti, q))
                        && !valid(pin, &x.pts[q])
                    {
                        bad.push((ti, q));
                    }
                }
            }
            if !bad.is_empty() {
                out.rejected += bad.len() as u64;
                banned.extend(bad);
                first = was_first;
                continue;
            }
            if s.tree.is_empty()
                && let (Some(c), Some(&n)) = (t[root].free, s.path.last())
            {
                let (l, at) = router.graph.point_of(kit, n);
                out.cross.push((c, l, at));
            }
            if s.tree.is_empty()
                && let (Some(pin), Some(&n)) = (t[root].pin, s.path.last())
                && let Some(q) = t[root].nodes.iter().position(|&m| m == n)
            {
                pick(router, &mut out, me, pin, &t[root], q);
            }
            for k in 0..s.path.len() {
                let n = s.path[k];
                if s.in_tree[n as usize] != tree_epoch {
                    s.in_tree[n as usize] = tree_epoch;
                    s.tree.push(n);
                }
            }
            last = reached;
            // A pin whose point the path ends at is reached there, and takes that point: there
            // is a via at the point it ends at only, never at one a path passes or one banned.
            for (k, x) in t.iter().enumerate() {
                if done[k] {
                    continue;
                }
                if let Some(pin) = x.pin
                    && let Some(q) = x.nodes.iter().position(|&m| m == reached)
                    && !banned.contains(&(k, q))
                {
                    done[k] = true;
                    pick(router, &mut out, me, pin, x, q);
                }
            }
            // The steps into wires and vias.
            let pts: Vec<(u8, Point)> = s
                .path
                .iter()
                .map(|&n| router.graph.point_of(kit, n))
                .collect();
            let (new_wires, new_vias) = segments(kit, &pts);
            let part = PieceRoute {
                wires: new_wires,
                vias: new_vias,
                ..PieceRoute::default()
            };
            mark_route(router, &part, me);
            out.wires.extend(part.wires);
            out.vias.extend(part.vias);
        }
        for x in t {
            if x.pin.is_some() {
                for &n in &x.nodes {
                    s.pad[n as usize] = false;
                }
            } else if x.free.is_none() {
                s.pad[x.nodes[0] as usize] = false;
            }
        }
    }
    for &(l, x, y) in cells {
        if inside(x, y) {
            s.guide[cell(l, x, y)] = false;
        }
    }
    out
}

/// The pad of the access via of `pt` on its layer and on the layer below, about the point.
fn access_rects(input: &DetailedInput, kit: &Kit<'_>, pt: &Terminal) -> Option<[Option<Rect>; 2]> {
    let v = pt.via?;
    let tl = usize::from(pt.layer);
    let on = |l: usize| via_pad(input, v, kit.layers[l].lib, pt.at);
    Some([on(tl), tl.checked_sub(1).and_then(on)])
}

/// The pads of the access via of point `q` of the pin set `x`, when a path that stops there
/// prices it against the via it came by: only another point than the preferred one (the pad of
/// the preferred point is in the shapes, and the marks price it), and only with the prices
/// inside a path on.
fn target_pad(
    input: &DetailedInput,
    kit: &Kit<'_>,
    x: &Term,
    q: usize,
) -> Option<[Option<Rect>; 2]> {
    if !kit.hops || x.pin.is_none() || x.idx.get(q).copied().unwrap_or(0) == 0 {
        return None;
    }
    access_rects(input, kit, x.pts.get(q)?)
}

/// The nodes the first search starts from at a pad, with the pad of the access via of the point
/// (none for the preferred point, which is in the shapes). `starts` are the nodes of the search,
/// the nodes of the pin set `r` when `free_root`, else the tree, whose pads are all `root_pad`.
fn root_pads(
    input: &DetailedInput,
    kit: &Kit<'_>,
    r: &Term,
    starts: &[u32],
    free_root: bool,
    root_pad: bool,
) -> Vec<(u32, [Option<Rect>; 2])> {
    let mut out = Vec::new();
    for (k, &n) in starts.iter().enumerate() {
        let (pad_here, pt) = if free_root && r.pin.is_some() {
            (r.pads[k], (r.idx[k] > 0).then(|| r.pts[k]))
        } else {
            (root_pad, None)
        };
        if pad_here {
            let rects = pt.and_then(|pt| access_rects(input, kit, &pt));
            out.push((n, rects.unwrap_or([None, None])));
        }
    }
    out
}

/// A planar access point (no via from the pin) off the tracks has no valid via: its pad would break
/// a rule with the pin, so a path that ends the run there with a via of its own pays a short. The
/// price covers both vias at the point, up and down, whatever the point is: the preferred one, an
/// alternate, the point a pin is at in the repair, with or without other points.
pub(super) fn forbid_planar(graph: &mut WindowGraph, kit: &Kit<'_>, t: &Terminal) {
    if t.via.is_none() && !on_tracks(kit, t) {
        graph.forbid_vias_at(kit, usize::from(t.layer), t.at);
    }
}

/// True when the point of `t` lies on a track of its layer and on a track of a neighbouring layer.
/// Any other point is off the grid of the tracks; its lines are in the graph all the same
/// ([`force_point`]).
pub(super) fn on_tracks(kit: &Kit<'_>, t: &Terminal) -> bool {
    let l = usize::from(t.layer);
    let info = &kit.layers[l];
    let (across, along) = if info.horizontal {
        (t.at.y, t.at.x)
    } else {
        (t.at.x, t.at.y)
    };
    info.tracks.binary_search(&across).is_ok()
        && [l.checked_sub(1), Some(l + 1)]
            .into_iter()
            .flatten()
            .filter_map(|o| kit.layers.get(o))
            .any(|o| o.tracks.binary_search(&along).is_ok())
}

/// The shapes of the via of access point `t` of net `owner`, as the check places them.
pub(super) fn via_shapes(input: &DetailedInput, owner: u32, t: &Terminal) -> Vec<Shape> {
    let Some(v) = t.via.and_then(|v| input.vias.get(v as usize)) else {
        return Vec::new();
    };
    v.pieces
        .iter()
        .map(|p| Shape {
            layer: p.layer,
            owner: Owner::Net(owner),
            rect: moved(p.rect, t.at),
            class: Class::Routed,
        })
        .collect()
}

/// True when `shapes` hold no violation that involves a routed shape (area, enclosed area and
/// grid rules left out, as in pin access): the rule queries of pin access, `AccessRules`.
fn clean(tech: &Arc<sc_drc::Tech>, shapes: Vec<Shape>, owner: u32, via: Rect) -> bool {
    let Some(first) = shapes.first() else {
        return true;
    };
    let mut area = first.rect;
    for x in &shapes {
        area = Rect {
            lo: Point {
                x: area.lo.x.min(x.rect.lo.x),
                y: area.lo.y.min(x.rect.lo.y),
            },
            hi: Point {
                x: area.hi.x.max(x.rect.hi.x),
                y: area.hi.y.max(x.rect.hi.y),
            },
        };
    }
    // A check of a few shapes: its building blocks run here and wake no worker.
    let built = sc_kernel::serial(|| Engine::build(Arc::clone(tech), shapes, Scope::Routed));
    let Ok((engine, _)) = built else {
        return false;
    };
    // Only what involves the new via counts: a violation of its owner at the via, and not one
    // the shapes around it have between them.
    let near = grown(via, 1);
    engine.check_region(grown(area, 1)).iter().all(|v| {
        matches!(
            v.rule,
            Rule::MinArea | Rule::MinEnclosedArea | Rule::OffGrid
        ) || !(v.owners.contains(&Some(Owner::Net(owner))) && touches(near, v.rect))
    })
}

/// The box of `shapes`.
fn box_of(shapes: &[Shape]) -> Rect {
    let mut it = shapes.iter();
    let mut b = it.next().map_or(
        Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 0, y: 0 },
        },
        |s| s.rect,
    );
    for x in it {
        b = Rect {
            lo: Point {
                x: b.lo.x.min(x.rect.lo.x),
                y: b.lo.y.min(x.rect.lo.y),
            },
            hi: Point {
                x: b.hi.x.max(x.rect.hi.x),
                y: b.hi.y.max(x.rect.hi.y),
            },
        };
    }
    b
}

/// True when the via of access point `alt` of net `me` breaks no rule against the fixed shapes
/// and the vias of the store around it (a pair check of pin access with the via placed, after
/// `[@fastpass24, p. 1570]`). The shapes of the preferred via `pref` of the same pin are left
/// out: only one of the points of a pin keeps its via.
fn via_clean(
    cx: &Context<'_>,
    kit: &Kit<'_>,
    input: &DetailedInput,
    me: u32,
    pref: &Terminal,
    alt: &Terminal,
) -> bool {
    let theirs = via_shapes(input, me, pref);
    via_clean_in(
        cx.local,
        cx.store.tech(),
        kit,
        input,
        me,
        alt,
        &Own::Covered(&theirs),
    )
}

/// What a check of an access via does with the shapes of its own net in the engine.
pub(super) enum Own<'a> {
    /// The shapes inside a shape of the list (the preferred via of the same pin) go with it, the
    /// others stay.
    Covered(&'a [Shape]),
    /// The routed shapes of the net are left out (they are ripped up with the net); the fixed
    /// shapes stay, and the listed shapes (the access vias of its other pins) are added.
    Ripped(&'a [Shape]),
}

/// The check of [`via_clean`] over the engine `local`.
pub(super) fn via_clean_in(
    local: &Engine,
    tech: &Arc<sc_drc::Tech>,
    kit: &Kit<'_>,
    input: &DetailedInput,
    me: u32,
    alt: &Terminal,
    own: &Own<'_>,
) -> bool {
    if alt.via.and_then(|v| input.vias.get(v as usize)).is_none() {
        return true;
    }
    let mine = via_shapes(input, me, alt);
    let mut shapes = mine.clone();
    let via_box = box_of(&mine);
    let mut layers: Vec<u16> = mine.iter().map(|x| x.layer).collect();
    layers.sort_unstable();
    layers.dedup();
    for &layer in &layers {
        let halo = kit.tech.halo(usize::from(layer));
        for m in mine.iter().filter(|x| x.layer == layer) {
            let q = grown(m.rect, halo);
            for (poly, _, piece) in local.maxrects(layer, q) {
                let owner = local.polys[poly as usize].owner;
                if owner == Owner::Net(me) {
                    let skip = match own {
                        // A shape of the preferred via of the pin goes with it.
                        Own::Covered(theirs) => theirs.iter().any(|t| {
                            t.layer == layer
                                && t.rect.lo.x <= piece.rect.lo.x
                                && t.rect.lo.y <= piece.rect.lo.y
                                && t.rect.hi.x >= piece.rect.hi.x
                                && t.rect.hi.y >= piece.rect.hi.y
                        }),
                        Own::Ripped(_) => !piece.fixed,
                    };
                    if skip {
                        continue;
                    }
                }
                shapes.push(Shape {
                    layer,
                    owner,
                    rect: piece.rect,
                    class: if piece.fixed {
                        Class::Fixed
                    } else {
                        Class::Routed
                    },
                });
            }
        }
    }
    if let Own::Ripped(others) = own {
        let reach = grown(via_box, kit.tech.max_halo());
        shapes.extend(others.iter().filter(|x| touches(reach, x.rect)).copied());
    }
    // Nothing but the via itself: no engine is built.
    if shapes.len() == mine.len() {
        return true;
    }
    shapes.sort_unstable_by_key(|x| (x.layer, x.owner, x.rect));
    shapes.dedup();
    clean(tech, shapes, me, via_box)
}

/// The points that pins took other than their preferred ones, by place: a point looks only at
/// the buckets around it. Looked up, never iterated in an order that reaches a result.
struct Taken {
    cell: i32,
    reach: i32,
    map: std::collections::BTreeMap<(i32, i32), Vec<(u32, Terminal)>>,
    len: usize,
}

impl Taken {
    fn new(kit: &Kit<'_>) -> Taken {
        // Two vias interact when their centres are closer than the halo plus both extents.
        let extent = kit.extent;
        let reach = kit
            .tech
            .max_halo()
            .saturating_add(2 * extent)
            .saturating_add(2);
        Taken {
            cell: reach.max(1),
            reach,
            map: std::collections::BTreeMap::new(),
            len: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn key(&self, at: Point) -> (i32, i32) {
        (at.x.div_euclid(self.cell), at.y.div_euclid(self.cell))
    }

    fn push(&mut self, id: u32, at: Terminal) {
        let k = self.key(at.at);
        self.map.entry(k).or_default().push((id, at));
        self.len += 1;
    }

    /// The points that can interact with a via at `at`.
    fn near(&self, at: Point) -> impl Iterator<Item = &(u32, Terminal)> {
        let lo = self.key(Point {
            x: at.x.saturating_sub(self.reach),
            y: at.y.saturating_sub(self.reach),
        });
        let hi = self.key(Point {
            x: at.x.saturating_add(self.reach),
            y: at.y.saturating_add(self.reach),
        });
        (lo.0..=hi.0)
            .flat_map(move |x| (lo.1..=hi.1).map(move |y| (x, y)))
            .filter_map(|k| self.map.get(&k))
            .flatten()
    }
}

/// True when the via of access point `alt` of net `me` breaks a rule with the via of a point
/// of another net in `taken` (a pin that went to a point other than its preferred one).
fn clashes(
    cx: &Context<'_>,
    kit: &Kit<'_>,
    input: &DetailedInput,
    me: u32,
    taken: &Taken,
    alt: &Terminal,
) -> bool {
    if taken.is_empty() {
        return false;
    }
    let halo = kit.tech.max_halo();
    let bbox = |t: &Terminal| -> Option<Rect> {
        let v = t.via.and_then(|v| input.vias.get(v as usize))?;
        v.pieces
            .iter()
            .map(|p| moved(p.rect, t.at))
            .reduce(|a, b| Rect {
                lo: Point {
                    x: a.lo.x.min(b.lo.x),
                    y: a.lo.y.min(b.lo.y),
                },
                hi: Point {
                    x: a.hi.x.max(b.hi.x),
                    y: a.hi.y.max(b.hi.y),
                },
            })
    };
    let Some(b) = bbox(alt) else { return false };
    let reach = grown(b, halo);
    let mine = via_shapes(input, me, alt);
    taken.near(alt.at).any(|(id, o)| {
        *id != me && bbox(o).is_some_and(|ob| touches(reach, ob)) && {
            let mut shapes = mine.clone();
            shapes.extend(via_shapes(input, *id, o));
            !clean(cx.store.tech(), shapes, me, b)
        }
    })
}

/// What the pad of an access point at node `n` meets: the price of the marks of the two wire
/// steps that meet at the node (metal of other owners that the wire there would touch or come
/// close to) and of the via pad at the node (metal of other owners it would touch or come close
/// to, and metal of its own net it would face across a gap under the spacing).
fn pad_marks(router: &Router<'_>, me: u32, n: u32, own_gap: bool) -> u64 {
    let g = &router.graph;
    let l = g.layer_of(n);
    let (i, c) = g.split(l, n);
    let grid = &g.grids[l];
    let node = grid.node(i, c) as usize;
    let marks = &g.marks;
    let mut worst = 0;
    let blk = block_cost(router.kit, l);
    let mut one = |at: usize| {
        let cost = |m: u32, price: u64, b: u64| fixed_cost(m, me, price, router.prices.fixed, b);
        worst = worst.max(
            cost(marks.wire_short[at], router.prices.short, blk)
                + cost(marks.wire_space[at], router.prices.space, 0),
        );
    };
    one(node);
    if c > 0 {
        one(node - 1);
    }
    // The pad is a via pad at the node: its short, spacing and same-net gap marks.
    let cost = |m: u32, price: u64, b: u64| fixed_cost(m, me, price, router.prices.fixed, b);
    worst
        + cost(marks.via_short[node], router.prices.short, blk)
        + cost(marks.via_space[node], router.prices.space, 0)
        + if own_gap && reads_as_own(marks.via_gap[node], me) {
            router.prices.gap
        } else {
            0
        }
        + if own_gap && is_own(marks.cut_at(node), me) {
            router.prices.hop
        } else {
            0
        }
}

/// Records that the route of pin `pin` ended at node `q` of its terminal `x`: the point other
/// than the preferred one marks its pad as metal of the net, and is reported.
fn pick(router: &mut Router<'_>, out: &mut PieceRoute, me: u32, pin: u32, x: &Term, q: usize) {
    if x.idx[q] == 0 {
        return;
    }
    let t = x.pts[q];
    out.picked.push((pin, t));
    let lib = router.kit.layers[usize::from(t.layer)].lib;
    if let Some(v) = t.via
        && let Some(r) = via_pad(router.input, v, lib, t.at)
    {
        let kit = router.kit;
        router.graph.mark_metal(kit, usize::from(t.layer), r, me);
    }
}

/// The wires and vias of a path of points: straight runs on one layer are one wire. A search may
/// step along a line and back, for the wire a minimum area asks of it, so a wire spans all the
/// points of its run: every node of a path has metal, and a later path may join it.
fn segments(kit: &Kit<'_>, pts: &[(u8, Point)]) -> (Vec<RoutedWire>, Vec<RoutedVia>) {
    let (mut wires, mut vias) = (Vec::new(), Vec::new());
    let run = |wires: &mut Vec<RoutedWire>, part: &[(u8, Point)]| {
        let key = |q: &&(u8, Point)| (q.1.x, q.1.y);
        if let (Some(lo), Some(hi)) = (part.iter().min_by_key(key), part.iter().max_by_key(key))
            && lo.1 != hi.1
        {
            wires.push(RoutedWire {
                layer: lo.0,
                a: lo.1,
                b: hi.1,
            });
        }
    };
    let mut start = 0usize;
    // The direction of the run since `start`: true for along y (a column). A run is one wire
    // while its steps keep one direction, so a step out and back stays in its wire and a turn
    // starts a new one.
    let mut axis: Option<bool> = None;
    for k in 1..pts.len() {
        let (a, b) = (pts[k - 1], pts[k]);
        if a.0 != b.0 {
            run(&mut wires, &pts[start..k]);
            let bottom = usize::from(a.0.min(b.0));
            vias.push(RoutedVia {
                via: kit.pairs[bottom].via,
                at: b.1,
            });
            start = k;
            axis = None;
            continue;
        }
        if a.1 == b.1 {
            continue;
        }
        let column = a.1.x == b.1.x;
        match axis {
            None => axis = Some(column),
            Some(c) if c == column => {}
            Some(_) => {
                // A turn on one layer: the path leaves the line it ran on.
                run(&mut wires, &pts[start..k]);
                start = k - 1;
                axis = Some(column);
            }
        }
    }
    run(&mut wires, &pts[start..]);
    (wires, vias)
}

/// The cost positions of a node: x, y, layer.
fn point_pos(r: &Router<'_>, n: u32) -> (i64, i64, i64) {
    let (l, at) = r.graph.point_of(r.kit, n);
    (r.kit.pos(at.x), r.kit.pos(at.y), i64::from(l))
}

/// Settles the minimum area of what a piece has: per layer the touching rectangles of its wires
/// and vias form polygons, and one below the rule grows at a wire end, or a via pad grows a wire,
/// on the side with room. A polygon that holds a point of `fixed_points` (a crossing, a cut at
/// the window edge) or a planar terminal of the lowest layer (a cell pin) is not touched: its
/// metal goes on beyond the window or into the pin. Returns the ends extended.
#[allow(
    clippy::too_many_lines,
    reason = "the polygons of one piece and the choice of a side"
)]
pub(super) fn fix_min_area(
    router: &mut Router<'_>,
    net: &super::DetailedNet,
    pins: &[u32],
    picked: &[(u32, Terminal)],
    fixed_points: &[(u8, Point)],
    wires: &mut Vec<RoutedWire>,
    vias: &[RoutedVia],
) -> u64 {
    let kit = router.kit;
    let mut count = 0u64;
    for (l, info) in kit.layers.iter().enumerate() {
        let Some(area) = kit.tech.min_area(usize::from(info.lib)) else {
            continue;
        };
        // The rectangles: wire index or `None` for a pad.
        let mut rects: Vec<(Rect, Option<usize>)> = Vec::new();
        for (k, w) in wires.iter().enumerate() {
            if usize::from(w.layer) == l {
                rects.push((router.layer_rect(l, w.a, w.b), Some(k)));
            }
        }
        for v in vias {
            let via = &router.input.vias[v.via as usize];
            if let Some(b) = kit.layers.iter().position(|i| i.lib == via.bottom) {
                let pair = kit.pairs[b];
                if b == l {
                    rects.push((moved(pair.bottom, v.at), None));
                } else if b + 1 == l {
                    rects.push((moved(pair.top, v.at), None));
                }
            }
        }
        // Access vias land their pad here too.
        let mut fixed: Vec<Rect> = Vec::new();
        for &pin in pins {
            let tm = picked
                .iter()
                .find(|x| x.0 == pin)
                .map_or(&net.terminals[pin as usize], |x| &x.1);
            if usize::from(tm.layer) != l {
                continue;
            }
            // The pad of an access via is metal of the piece. A planar terminal on the lowest
            // layer is a cell pin, whose shape holds the area; the shape of a planar terminal
            // on another layer (an I/O pin) is not known to the router and may be small, so
            // its polygon is settled like any other (the area of the pin is not counted), which
            // grows a stub when a via leaves a small pin at once.
            if let Some(v) = tm.via {
                if let Some(r) = via_pad(router.input, v, info.lib, tm.at) {
                    rects.push((r, None));
                }
            } else if l == 0 {
                fixed.push(Rect {
                    lo: tm.at,
                    hi: tm.at,
                });
            }
        }
        for &(cl, at) in fixed_points {
            if usize::from(cl) == l {
                fixed.push(Rect { lo: at, hi: at });
            }
        }
        if rects.is_empty() {
            continue;
        }
        // Touching rectangles form a polygon.
        let n = rects.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(p: &mut [usize], mut a: usize) -> usize {
            while p[a] != a {
                p[a] = p[p[a]];
                a = p[a];
            }
            a
        }
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_unstable_by_key(|&i| (rects[i].0.lo.x, i));
        for (s, &i) in order.iter().enumerate() {
            for &j in &order[s + 1..] {
                if rects[j].0.lo.x > rects[i].0.hi.x {
                    break;
                }
                if touches(rects[i].0, rects[j].0) {
                    let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                    if a != b {
                        parent[a.max(b)] = a.min(b);
                    }
                }
            }
        }
        let roots: Vec<usize> = (0..n).map(|i| find(&mut parent, i)).collect();
        let mut seen: Vec<usize> = roots.clone();
        seen.sort_unstable();
        seen.dedup();
        for root in seen {
            let members: Vec<usize> = (0..n).filter(|&i| roots[i] == root).collect();
            if fixed
                .iter()
                .any(|f| members.iter().any(|&m| touches(rects[m].0, *f)))
            {
                continue;
            }
            let list: Vec<(Rect, bool)> = members.iter().map(|&m| (rects[m].0, false)).collect();
            let Ok(geom) = sc_drc::poly::build(&list) else {
                continue;
            };
            if geom.area >= area {
                continue;
            }
            // The missing length at the wire width, on the manufacturing grid.
            let width = i64::from(info.width.max(1));
            let grid = i64::from(kit.tech.grid.max(1));
            let mut more = (area - geom.area + width - 1) / width;
            more = (more + grid - 1) / grid * grid;
            let more = more as i32;
            // The longest wire of the polygon along the layer (a wrong-way step lies between two
            // tracks and is never grown), else the first via pad: extend along the layer.
            let wire = members
                .iter()
                .filter_map(|&m| rects[m].1)
                .filter(|&k| {
                    let w = &wires[k];
                    (w.a.y == w.b.y) == info.horizontal
                })
                .max_by_key(|&k| {
                    let w = &wires[k];
                    (
                        (w.a.x - w.b.x).abs() + (w.a.y - w.b.y).abs(),
                        std::cmp::Reverse(k),
                    )
                });
            let (lo, hi, across) = if let Some(k) = wire {
                let w = &wires[k];
                if info.horizontal {
                    (w.a.x.min(w.b.x), w.a.x.max(w.b.x), w.a.y)
                } else {
                    (w.a.y.min(w.b.y), w.a.y.max(w.b.y), w.a.x)
                }
            } else {
                let Some(&pad) = members.iter().find(|&&m| rects[m].1.is_none()) else {
                    continue;
                };
                let r = rects[pad].0;
                let c = Point {
                    x: i32::midpoint(r.lo.x, r.hi.x),
                    y: i32::midpoint(r.lo.y, r.hi.y),
                };
                if info.horizontal {
                    (c.x, c.x, c.y)
                } else {
                    (c.y, c.y, c.x)
                }
            };
            // The wire runs from the edge of the polygon, so that all it adds is new metal.
            let hw = info.width / 2;
            let bb = members.iter().map(|&m| rects[m].0);
            let (bb_lo, bb_hi) = if info.horizontal {
                (
                    bb.clone().map(|r| r.lo.x).min().unwrap_or(lo),
                    bb.map(|r| r.hi.x).max().unwrap_or(hi),
                )
            } else {
                (
                    bb.clone().map(|r| r.lo.y).min().unwrap_or(lo),
                    bb.map(|r| r.hi.y).max().unwrap_or(hi),
                )
            };
            let (lo, hi) = (lo.min(bb_lo + hw), hi.max(bb_hi - hw));
            let (win_lo, win_hi) = if info.horizontal {
                (router.rect.lo.x, router.rect.hi.x)
            } else {
                (router.rect.lo.y, router.rect.hi.y)
            };
            let room =
                |r: &Router<'_>, from: i32, to: i32| side_free(r, l, across, from, to, net.id);
            let tip = |r: &Router<'_>, at: i32, up: bool| {
                tip_free(r.kit, &r.graph, l, across, at, up, net.id)
            };
            let up_ok =
                hi + more <= win_hi && room(router, hi, hi + more) && tip(router, hi + more, true);
            let dn_ok =
                lo - more >= win_lo && room(router, lo - more, lo) && tip(router, lo - more, false);
            let (new_lo, new_hi) = if up_ok || !dn_ok && hi + more <= win_hi {
                (lo, hi + more)
            } else if lo - more >= win_lo {
                (lo - more, hi)
            } else {
                // No side holds it all inside the window: what fits on each side.
                let u = (win_hi - hi).clamp(0, more);
                (lo - (more - u).min(lo - win_lo), hi + u)
            };
            let pt = |v: i32| {
                if info.horizontal {
                    Point { x: v, y: across }
                } else {
                    Point { x: across, y: v }
                }
            };
            if let Some(k) = wire {
                wires[k].a = pt(new_lo);
                wires[k].b = pt(new_hi);
            } else {
                wires.push(RoutedWire {
                    layer: l as u8,
                    a: pt(new_lo),
                    b: pt(new_hi),
                });
            }
            router.mark_wire(l, pt(new_lo), pt(new_hi), net.id);
            count += 1;
        }
    }
    count
}

/// True when a wire end at `at` on the track `across` (the high end when `up`) has no other
/// owner's metal in its end regions, read at the node nearest the end.
pub(super) fn tip_free(
    kit: &Kit<'_>,
    graph: &WindowGraph,
    l: usize,
    across: i32,
    at: i32,
    up: bool,
    me: u32,
) -> bool {
    if !kit.ends {
        return true;
    }
    let g = &graph.grids[l];
    let Ok(i) = g.lines.binary_search(&across) else {
        return true;
    };
    let nc = g.coords.len();
    if nc == 0 {
        return true;
    }
    let c = if up {
        g.coords.partition_point(|&v| v < at).min(nc - 1)
    } else {
        g.coords.partition_point(|&v| v <= at).saturating_sub(1)
    };
    let m = graph
        .marks
        .end_at(g.node(i as u32, c as u32) as usize, END_WIRE, up);
    m == EMPTY || is_own(m, me)
}

/// True when the track at `across` has no mark of another owner on `from..to`.
fn side_free(r: &Router<'_>, l: usize, across: i32, from: i32, to: i32, me: u32) -> bool {
    let g = &r.graph.grids[l];
    let Ok(i) = g.lines.binary_search(&across) else {
        return false;
    };
    let nc = g.coords.len();
    if nc < 2 {
        return false;
    }
    let c0 = g.coords.partition_point(|&v| v <= from).saturating_sub(1);
    let c1 = g.coords.partition_point(|&v| v < to).min(nc - 1);
    let row = g.base as usize + i * nc;
    (c0..c1).all(|c| {
        let m = r.graph.marks.wire_space[row + c];
        m == EMPTY || is_own(m, me)
    })
}

/// The pad of a via on a layer about `at`.
pub(super) fn via_pad(input: &DetailedInput, via: u32, lib: u16, at: Point) -> Option<Rect> {
    let v = input.vias.get(via as usize)?;
    let mut out: Option<Rect> = None;
    for piece in v.pieces.iter().filter(|p| p.layer == lib) {
        let r = moved(piece.rect, at);
        out = Some(out.map_or(r, |o: Rect| Rect {
            lo: Point {
                x: o.lo.x.min(r.lo.x),
                y: o.lo.y.min(r.lo.y),
            },
            hi: Point {
                x: o.hi.x.max(r.hi.x),
                y: o.hi.y.max(r.hi.y),
            },
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_pieces_are_routed_by_terminals_then_the_area_of_their_pins_then_the_net_id() {
        use super::{DetailedInput, Piece, Term, Terminal, route_order};
        use crate::detailed::DetailedNet;
        use sc_core::geom::Point;
        let t = |x, y| Terminal {
            at: Point { x, y },
            layer: 0,
            via: None,
        };
        // Nets 0 to 4 with ids 50, 40, 30, 20, 10: each piece lists the terminals it has.
        let input = DetailedInput {
            nets: vec![
                DetailedNet {
                    id: 50,
                    terminals: vec![t(0, 0), t(100, 100), t(50, 50)],
                    ..DetailedNet::default()
                },
                DetailedNet {
                    id: 40,
                    terminals: vec![t(0, 0), t(1000, 1000)],
                    ..DetailedNet::default()
                },
                DetailedNet {
                    id: 30,
                    terminals: vec![t(0, 0), t(100, 100)],
                    ..DetailedNet::default()
                },
                DetailedNet {
                    id: 20,
                    terminals: vec![t(0, 0), t(100, 100)],
                    ..DetailedNet::default()
                },
                DetailedNet {
                    id: 10,
                    terminals: Vec::new(),
                    ..DetailedNet::default()
                },
            ],
            ..DetailedInput::default()
        };
        let piece = |net: u32, pins: &[u32]| Piece {
            net,
            window: 0,
            pins: pins.to_vec(),
            crosses: Vec::new(),
            cells: Vec::new(),
            lo: (0, 0),
            hi: (0, 0),
            wish: Point { x: 0, y: 0 },
        };
        let pieces = [
            piece(0, &[0, 1, 2]),
            piece(1, &[0, 1]),
            piece(2, &[0, 1]),
            piece(3, &[0, 1]),
            piece(4, &[]),
        ];
        let n = |k: usize| vec![Term::default(); k];
        // The pass-through piece has two crossings and no pin.
        let terms = [n(3), n(2), n(2), n(2), n(2)];
        // Two terminals first: the piece with no pin (area 0), then the small boxes (net id 20
        // before 30), then the large one; the piece of three terminals is last.
        assert_eq!(route_order(&input, &pieces, &terms), [4, 3, 2, 1, 0]);
    }

    #[test]
    fn a_conflict_with_a_shape_that_blocks_every_net_costs_the_fixed_factor_and_one_with_a_net_once()
     {
        use super::{
            super::graph::{FIXED, HELD, MANY},
            FIXED_ONE, fixed_cost, reads_as_own,
        };
        assert!(reads_as_own(5, 5) && reads_as_own(MANY, 5) && reads_as_own(FIXED, 5));
        assert!(
            !reads_as_own(HELD, 5),
            "a net outside the clip is not my gap"
        );
        assert!(!reads_as_own(7, 5));
        let (one, ten) = (FIXED_ONE, 10 * FIXED_ONE);
        {
            use super::super::graph::{
                BLOCKED, OBSTRUCT, add_for_test, is_block, is_fixed, is_own, pin_mark, supply_mark,
            };
            let (pin, rail) = (pin_mark(3), supply_mark(9));
            assert!(is_fixed(pin) && !is_block(pin) && is_own(pin, 3) && !is_own(pin, 4));
            assert!(is_block(rail) && !is_fixed(rail) && is_own(rail, 9));
            assert!(is_block(OBSTRUCT) && is_block(BLOCKED) && !is_fixed(OBSTRUCT));
            assert_eq!(fixed_cost(pin, 3, 64, ten, 0), 0, "its own pin");
            assert_eq!(fixed_cost(pin, 4, 64, ten, 7), 640, "a pin of another net");
            assert_eq!(fixed_cost(rail, 9, 64, ten, 500), 0, "its own supply");
            // A blocking mark pays the fixed price and the blocked cost once, as a short mark.
            assert_eq!(
                fixed_cost(rail, 4, 64, ten, 500),
                640 + 500,
                "the blocked cost"
            );
            assert_eq!(
                fixed_cost(rail, 4, 64, ten, 0),
                640,
                "a spacing mark of a rail"
            );
            assert_eq!(
                fixed_cost(OBSTRUCT, 4, 64, one, 500),
                64 + 500,
                "an obstruction"
            );
            // A pin unblocks an obstruction but the fixed price stays, also for the net of the
            // pin; a net's metal under it does not unblock.
            assert_eq!(add_for_test(&[OBSTRUCT, pin]), FIXED);
            assert_eq!(add_for_test(&[pin, OBSTRUCT]), FIXED);
            assert_eq!(
                fixed_cost(FIXED, 3, 64, one, 0),
                64,
                "own pin under an obstruction"
            );
            assert_eq!(add_for_test(&[OBSTRUCT, FIXED]), FIXED);
            assert_eq!(add_for_test(&[OBSTRUCT, 5]), BLOCKED);
            assert_eq!(add_for_test(&[rail, 5]), BLOCKED);
            assert_eq!(add_for_test(&[OBSTRUCT, pin, rail]), BLOCKED);
        }
        assert_eq!(fixed_cost(HELD, 5, 64, ten, 0), 64, "the routed price");
        assert_eq!(fixed_cost(EMPTY, 5, 64, ten, 0), 0);
        assert_eq!(fixed_cost(5, 5, 64, ten, 0), 0, "its own metal is free");
        assert_eq!(fixed_cost(7, 5, 64, ten, 0), 64, "another net");
        assert_eq!(fixed_cost(FIXED, 5, 64, ten, 0), 640, "a fixed shape");
        assert_eq!(fixed_cost(FIXED, 5, 64, one, 0), 64, "the search");
        assert_eq!(
            fixed_cost(FIXED, 5, 64, 3 * FIXED_ONE / 2, 0),
            96,
            "a ratio of the table that is no whole number"
        );
        for f in [1, 10, 100] {
            assert_eq!(
                fixed_cost(MANY, 5, 64, f * FIXED_ONE, 0),
                64,
                "two nets cost once at {f}"
            );
        }
    }

    use sc_core::geom::{Point, Rect};
    use sc_db::library::{EolEndToEnd, EolSpacing, Layer, LayerKind, LayerRules};
    use sc_drc::Tech;

    use super::super::graph::{
        CLS_DOWN, CLS_HI, CLS_LO, CLS_UP, EMPTY, END_DOWN, END_UP, END_WIRE, LayerInfo, LayerUse,
        PairVia, WindowGraph,
    };
    use super::{
        Extra, Kit, Landing, MAX_BACK, NetView, Pool, Prices, Release, RoutedWire, Run,
        SearchGraph, SearchWork, Term, root_pads, segments, target_pad, tip_free,
    };

    #[test]
    fn the_pool_keeps_a_memory_until_the_step_releases_it() {
        let pool = Pool::new();
        pool.give(SearchWork::sized(64));
        assert_eq!(pool.len(), 1);
        // A memory taken again is the one given back: it is not allocated anew.
        let w = pool.take();
        assert_eq!((pool.len(), w.held()), (0, 64));
        pool.give(w);
        drop(Release(&pool));
        assert_eq!(pool.len(), 0);
        assert_eq!(pool.take().held(), 0);
    }

    fn at(x: i32, y: i32) -> (u8, Point) {
        (0, Point { x, y })
    }

    #[test]
    fn a_step_out_and_back_keeps_its_metal() {
        let tech = Tech::new(&[], &[], 1000, 1).0;
        let kit = Kit {
            layers: Vec::new(),
            pairs: Vec::new(),
            xs: &[],
            ys: &[],
            pitch: 1,
            tech: &tech,
            ends: false,
            hops: true,
            ww: crate::detailed::graph::WrongWay::default(),
            extent: 0,
        };
        // Along the line to x = 900 and back: the wire reaches 900, which a later path may join.
        let pts = [at(100, 5), at(300, 5), at(900, 5), at(300, 5)];
        let (wires, vias) = segments(&kit, &pts);
        assert_eq!(vias, []);
        assert_eq!(
            wires,
            [RoutedWire {
                layer: 0,
                a: Point { x: 100, y: 5 },
                b: Point { x: 900, y: 5 },
            }]
        );
    }

    #[test]
    fn a_step_out_and_back_before_a_turn_is_a_wire_of_its_own_and_no_diagonal() {
        // From a pad at (310, 100) the path steps 20 along the row and back for the minimum
        // area, then goes up the column: two straight wires, never one that spans both.
        let tech = Tech::new(&[], &[], 1000, 1).0;
        let kit = Kit {
            layers: Vec::new(),
            pairs: Vec::new(),
            xs: &[],
            ys: &[],
            pitch: 1,
            tech: &tech,
            ends: false,
            hops: true,
            ww: crate::detailed::graph::WrongWay::default(),
            extent: 0,
        };
        let pts = [
            at(310, 100),
            at(290, 100),
            at(310, 100),
            at(310, 440),
            at(850, 440),
        ];
        let (wires, vias) = segments(&kit, &pts);
        assert_eq!(vias, []);
        for w in &wires {
            assert!(w.a.x == w.b.x || w.a.y == w.b.y, "{w:?}");
        }
        assert_eq!(wires.len(), 3, "{wires:?}");
    }

    #[test]
    fn a_stub_turns_into_a_second_wire() {
        let tech = Tech::new(&[], &[], 1000, 1).0;
        let kit = Kit {
            layers: Vec::new(),
            pairs: Vec::new(),
            xs: &[],
            ys: &[],
            pitch: 1,
            tech: &tech,
            ends: false,
            hops: true,
            ww: crate::detailed::graph::WrongWay::default(),
            extent: 0,
        };
        let (wires, _) = segments(&kit, &[at(100, 5), at(100, 50), at(400, 50)]);
        assert_eq!(wires.len(), 2);
        assert_eq!(wires[0].b, Point { x: 100, y: 50 });
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    /// `m1` horizontal and `m2` vertical, width 100, with an end-of-line rule on both.
    fn end_tech() -> Tech {
        tech_with(false)
    }

    /// [`end_tech`], and with `spacing` a plain spacing of 100 on both.
    fn tech_with(spacing: bool) -> Tech {
        tech_built(spacing, None)
    }

    /// [`tech_with`], and with `cut` the default spacing of a cut spacing table of `v1`, whose
    /// one class is the 60 wide cut of the kit.
    fn tech_built(spacing: bool, cut: Option<i32>) -> Tech {
        let l = |name: &str, kind, direction| Layer {
            name: name.to_owned(),
            kind,
            direction,
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let layers = vec![
            l(
                "m1",
                LayerKind::Routing,
                Some(sc_db::library::Direction::Horizontal),
            ),
            l("v1", LayerKind::Cut, None),
            l(
                "m2",
                LayerKind::Routing,
                Some(sc_db::library::Direction::Vertical),
            ),
        ];
        let mut rules = vec![LayerRules::default(); 3];
        for k in [0, 2] {
            let r = &mut rules[k];
            if spacing {
                r.spacing.push(sc_db::library::Spacing {
                    min: 100,
                    rule: sc_db::library::SpacingRule::Plain,
                });
            }
            r.eol_spacing.push(EolSpacing {
                space: 100,
                eol_width: 150,
                exact_width: false,
                wrong_dir_space: None,
                opposite_width: None,
                within: 50,
                wrong_dir_within: None,
                same_mask: false,
                end_prl: None,
                end_to_end: Some(EolEndToEnd {
                    space: 300,
                    cut_space: None,
                    extension: None,
                    other_end_width: None,
                }),
                length: None,
                parallel_edge: None,
                enclose_cut: None,
            });
        }
        if let Some(default) = cut {
            let c = sc_db::library::CutClassRef {
                class: 0,
                edge: None,
            };
            rules[1].cut_classes = vec![sc_db::library::CutClass {
                name: "c".to_owned(),
                width: 60,
                length: None,
                cuts: None,
            }];
            rules[1]
                .cut_spacing_tables
                .push(sc_db::library::CutSpacingTable {
                    default: Some(default),
                    same: None,
                    layer: None,
                    center_to_center: Vec::new(),
                    center_and_edge: None,
                    prl: None,
                    cols: vec![c],
                    rows: vec![c],
                    entries: vec![sc_db::library::CutTableEntry {
                        spacing1: None,
                        spacing2: None,
                    }],
                });
        }
        Tech::new(&layers, &rules, 1000, 1).0
    }

    /// The pieces of a search over `m1` and `m2` of one window with tracks every 200, and the
    /// price of an end (`SPACE`) of 64.
    struct Fix {
        tech: Tech,
        xs: Vec<i32>,
        need: i32,
    }

    const SPACE: u64 = 64;
    /// The owner of the metal the marks stand for, and of the net searching.
    const OTHER: u32 = 5;
    const ME: u32 = 1;

    impl Fix {
        fn new(need: i32) -> Fix {
            Fix {
                tech: end_tech(),
                xs: vec![0, 2000],
                need,
            }
        }

        /// A fix with a spacing of 100 for the pads inside a path.
        fn spaced(need: i32) -> Fix {
            Fix {
                tech: tech_with(true),
                ..Fix::new(need)
            }
        }

        fn kit(&self) -> Kit<'_> {
            let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
            let info = |lib, horizontal| LayerInfo {
                lib,
                horizontal,
                width: 100,
                tracks: tracks.clone(),
                need: self.need,
                along_pitch: 200,
                wrong_way: false,
            };
            let pad = rect(-50, -50, 50, 50);
            Kit {
                layers: vec![info(0, true), info(2, false)],
                pairs: vec![PairVia {
                    via: 0,
                    cut_lib: 1,
                    bottom: pad,
                    cut: rect(-30, -30, 30, 30),
                    top: pad,
                }],
                xs: &self.xs,
                ys: &self.xs,
                pitch: 200,
                tech: &self.tech,
                ends: true,
                hops: false,
                ww: crate::detailed::graph::WrongWay::default(),
                extent: 0,
            }
        }
    }

    fn graph(kit: &Kit<'_>) -> WindowGraph {
        let uses: Vec<LayerUse> = (0..2)
            .map(|_| LayerUse {
                used: vec![true],
                forced: Vec::new(),
                coords: Vec::new(),
            })
            .collect();
        WindowGraph::build(kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses)
    }

    /// The node of layer `l` at the point (`x`, `y`).
    fn node(g: &WindowGraph, kit: &Kit<'_>, l: usize, x: i32, y: i32) -> u32 {
        g.grid_node(kit, l, Point { x, y }).unwrap()
    }

    /// Sets the end mark of `kind` on one side at `n` to the other owner.
    fn mark(g: &mut WindowGraph, n: u32, kind: usize, hi: bool) {
        g.marks.end[n as usize * 6 + kind * 2 + usize::from(hi)] = OTHER;
    }

    thread_local! {
        /// Set: no node of the views is inside the guide, and a via off the guide costs this.
        static OFF_GUIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    }

    /// Runs `f` on a view over the graph, targeting `target` (a node).
    fn with_view<T>(
        kit: &Kit<'_>,
        g: &WindowGraph,
        target: u32,
        f: impl FnOnce(&NetView<'_>) -> T,
    ) -> T {
        with_view_extra(kit, g, target, &Extra::default(), f)
    }

    /// [`with_view`] with the marker prices `extra`.
    fn with_view_extra<T>(
        kit: &Kit<'_>,
        g: &WindowGraph,
        target: u32,
        extra: &Extra,
        f: impl FnOnce(&NetView<'_>) -> T,
    ) -> T {
        with_view_pads(kit, g, target, extra, &[], &[], f)
    }

    /// [`with_view_extra`] with the access via pads `pads` of the target (its pad is the first)
    /// and the pads `roots` of the nodes a search starts from.
    fn with_view_pads<T>(
        kit: &Kit<'_>,
        g: &WindowGraph,
        target: u32,
        extra: &Extra,
        pads: &[[Option<Rect>; 2]],
        roots: &[(u32, [Option<Rect>; 2])],
        f: impl FnOnce(&NetView<'_>) -> T,
    ) -> T {
        with_view_full(kit, g, target, extra, pads, roots, (0, None), f)
    }

    /// [`with_view_pads`] with the stop price `price` at the target and, with `tracks`, the
    /// track change and the stop price in the heuristic.
    #[allow(clippy::too_many_arguments, reason = "a test helper")]
    fn with_view_full<T>(
        kit: &Kit<'_>,
        g: &WindowGraph,
        target: u32,
        extra: &Extra,
        pads: &[[Option<Rect>; 2]],
        roots: &[(u32, [Option<Rect>; 2])],
        (stop, tracks): (u32, Option<u64>),
        f: impl FnOnce(&NetView<'_>) -> T,
    ) -> T {
        with_view_multi(kit, g, &[(target, stop)], extra, pads, roots, tracks, f)
    }

    /// [`with_view_full`] with several terminals, each a node and its stop price; the first is
    /// the nearest. The pad of the first is the one `pads` gives.
    #[allow(clippy::too_many_arguments, reason = "a test helper")]
    fn with_view_multi<T>(
        kit: &Kit<'_>,
        g: &WindowGraph,
        terms: &[(u32, u32)],
        extra: &Extra,
        pads: &[[Option<Rect>; 2]],
        roots: &[(u32, [Option<Rect>; 2])],
        tracks: Option<u64>,
        f: impl FnOnce(&NetView<'_>) -> T,
    ) -> T {
        let costs = COSTS.with(std::cell::Cell::get);
        let off_guide = OFF_GUIDE.with(std::cell::Cell::get);
        let grid = GRID_PRICES.with(std::cell::Cell::get);
        let (across, off_track) = grid.map_or((3, 4), |g| (g.0, g.1));
        let target = terms[0].0;
        let nodes = g.n_nodes as usize;
        let mut price = vec![0u32; nodes];
        let mut targets = vec![0u32; nodes];
        for &(n, p) in terms {
            price[n as usize] = p;
            targets[n as usize] = 1;
        }
        let mut root_at = vec![0u32; nodes];
        let mut root_rects = Vec::new();
        for &(n, r) in roots {
            root_rects.push(r);
            root_at[n as usize] = root_rects.len() as u32;
        }
        let mut pad_at = vec![0u32; nodes];
        if !pads.is_empty() {
            pad_at[target as usize] = 1;
        }
        let region: Vec<(u32, u32, u32, u32)> = g
            .grids
            .iter()
            .map(|x| (0, x.lines.len() as u32, 0, x.coords.len() as u32))
            .collect();
        let aims: Vec<(u64, super::Aim)> = terms
            .iter()
            .enumerate()
            .map(|(k, &(n, stop))| {
                let l = g.layer_of(n);
                let (_, at) = g.point_of(kit, n);
                let (x, y) = (kit.pos(at.x), kit.pos(at.y));
                let mut a = super::Aim::point(x, y, l);
                if tracks.is_some() {
                    let horizontal = kit.layers[l].horizontal;
                    a.line_layer = Some(l);
                    a.lines = vec![if horizontal { y } else { x }];
                    a.min_price = u64::from(stop);
                }
                (k as u64, a)
            })
            .collect();
        let (aim, more) = super::combine_aims(aims);
        let view = NetView {
            kit,
            g,
            me: ME,
            prices: Prices {
                via: grid.map_or(tracks.unwrap_or(16), |g| g.2),
                short: 64,
                fixed: super::FIXED_ONE,
                space: SPACE,
                gap: 16,
                hop: 2 * SPACE,
                min_area: 128,
                outside: 1,
                across,
                off_track,
                off_guide_via: off_guide.unwrap_or(tracks.unwrap_or(16)),
                access: 0,
                per_length: costs.is_some(),
                drc: costs.map_or(0, |c| c.0),
                marker: costs.map_or(40, |c| c.1),
                fixed_mult: costs.map_or(0, |c| c.2),
            },
            more,
            aim,
            region: &region,
            guide: &[off_guide.is_none(); 2],
            target: &targets,
            epoch: 1,
            pad: &vec![false; nodes],
            pad_at: &pad_at,
            pad_rects: pads,
            roots: &root_rects,
            root_at: &root_at,
            price: &price,
            extra,
            states: g.n_states as usize,
            ring: 64,
        };
        f(&view)
    }

    #[test]
    fn two_arrivals_at_a_pad_keep_their_own_price_for_the_via_out() {
        let fix = Fix::new(0);
        let kit = fix.kit();
        let mut g = graph(&kit);
        let x = node(&g, &kit, 0, 700, 500);
        let (left, right) = (node(&g, &kit, 0, 500, 500), node(&g, &kit, 0, 900, 500));
        let top = node(&g, &kit, 1, 700, 500);
        // Another owner's metal in the end region on the high side of the pad at `x`: a path
        // that came from the low side leaves it open on the high side and pays.
        mark(&mut g, x, END_UP, true);
        let (found, first) = with_view(&kit, &g, top, |view| {
            let mut w = SearchWork::default();
            // The two sources differ by 1: the arrival from the left has g 16, from the right 17.
            let srcs = [
                (view.state_of_node(left, 0), 0),
                (view.state_of_node(right, 0), 1),
            ];
            let found = w.run(view, srcs).unwrap();
            let mut v = found.node;
            while let Some(q) = w.parent(v) {
                v = q;
            }
            (found, view.node_of_state(v))
        });
        // The price of the end (64) is beyond the difference (1): the path from the right, which
        // leaves the low side open, takes the via without it.
        assert_eq!(first, right);
        assert_eq!(found.cost, 17 + 16);
    }

    #[test]
    fn a_wire_leaving_a_via_pad_pays_once_for_the_end_it_leaves_behind() {
        let fix = Fix::new(0);
        let kit = fix.kit();
        let mut g = graph(&kit);
        let x = node(&g, &kit, 1, 700, 500);
        // Metal in the end region of the bottom... of the pad of the via from below, on the
        // low side.
        mark(&mut g, x, END_DOWN, false);
        let target = node(&g, &kit, 1, 700, 900);
        let costs = with_view(&kit, &g, target, |view| {
            let l = 1;
            let (i, c) = g.split(l, x);
            let v = view.state(l, i, c, 0, CLS_UP);
            let mut out = Vec::new();
            view.edges(v, &[], |u, cost, _| out.push((view.node_of_state(u), cost)));
            out
        });
        let step = |n: u32| costs.iter().find(|x| x.0 == n).unwrap().1;
        let up = node(&g, &kit, 1, 700, 700);
        let down = node(&g, &kit, 1, 700, 300);
        // A step of 200 costs 16 * 200 / 200 = 16. Going up leaves the low side open: a price.
        assert_eq!((step(up), step(down)), (16 + SPACE, 16));
    }

    #[test]
    fn the_last_pad_of_a_path_that_stops_by_a_via_has_its_ends_priced() {
        let fix = Fix::new(0);
        let kit = fix.kit();
        let mut g = graph(&kit);
        let x = node(&g, &kit, 1, 700, 500);
        let stop = |g: &WindowGraph, cls: u32| {
            with_view(&kit, g, x, |view| {
                let (i, c) = g.split(1, x);
                view.stop(view.state(1, i, c, 0, cls), &[])
            })
        };
        assert_eq!(stop(&g, CLS_UP), Some(0));
        mark(&mut g, x, END_DOWN, true);
        // The pad of the via from below, on the high side; a path that came along the line
        // ends in no pad, and the pad of the other direction is another mark.
        assert_eq!(stop(&g, CLS_UP), Some(SPACE));
        assert_eq!(stop(&g, CLS_LO), Some(0));
        assert_eq!(stop(&g, CLS_DOWN), Some(0));
        mark(&mut g, x, END_UP, false);
        assert_eq!(stop(&g, CLS_DOWN), Some(SPACE));
    }

    #[test]
    fn a_via_up_is_priced_by_the_top_pad_and_a_via_down_by_the_bottom_one() {
        let fix = Fix::new(0);
        let kit = fix.kit();
        let mut g = graph(&kit);
        let x = node(&g, &kit, 0, 700, 500);
        // Only the pad of a via going up (END_UP) has metal at its high side.
        mark(&mut g, x, END_UP, true);
        let target = node(&g, &kit, 1, 700, 500);
        let cost = |g: &WindowGraph, cls: u32| {
            with_view(&kit, g, target, |view| {
                let (i, c) = g.split(0, x);
                let v = view.state(0, i, c, 0, cls);
                let mut up = 0;
                view.edges(v, &[], |u, cost, _| {
                    if view.node_of_state(u) == target {
                        up = cost;
                    }
                });
                up
            })
        };
        assert_eq!(cost(&g, CLS_LO), 16 + SPACE);
        assert_eq!(cost(&g, CLS_HI), 16);
    }

    /// The kit of the tests of the prices inside a path: states of short runs, pads of half side
    /// `half`, no end rules.
    fn hop_kit(fix: &Fix, half: i32) -> Kit<'_> {
        let mut kit = fix.kit();
        kit.hops = true;
        kit.ends = false;
        let pad = rect(-half, -half, half, half);
        kit.pairs[0].bottom = pad;
        kit.pairs[0].top = pad;
        kit
    }

    /// A state of the path: layer `l` at the point (`x`, `y`), in state `k` of its node.
    fn at_state(
        view: &NetView<'_>,
        g: &WindowGraph,
        kit: &Kit<'_>,
        l: usize,
        x: i32,
        y: i32,
        k: u32,
    ) -> u32 {
        let (i, c) = g.split(l, node(g, kit, l, x, y));
        view.state(l, i, c, k, 0)
    }

    /// The cost of the via up at (`x`, `y`) of `m1` when the path came by the nodes `back`
    /// (`(layer, x, y, state)`, the parent first) and is at `k`.
    fn via_up(
        fix: &Fix,
        half: i32,
        at: (i32, i32),
        k: u32,
        back: &[(usize, i32, i32, u32)],
    ) -> u64 {
        let kit = hop_kit(fix, half);
        let g = graph(&kit);
        let top = node(&g, &kit, 1, at.0, at.1);
        with_view(&kit, &g, top, |view| {
            let states: Vec<u32> = back
                .iter()
                .map(|&(l, x, y, k)| at_state(view, &g, &kit, l, x, y, k))
                .collect();
            let v = at_state(view, &g, &kit, 0, at.0, at.1, k);
            let mut out = None;
            view.edges(v, &states, |u, cost, _| {
                if view.node_of_state(u) == top {
                    out = Some(cost);
                }
            });
            out.unwrap()
        })
    }

    #[test]
    fn a_via_off_the_guide_pays_the_price_of_the_search_and_none_in_a_row_without_guides() {
        let fix = Fix::spaced(0);
        let kit = hop_kit(&fix, 70);
        let g = graph(&kit);
        let top = node(&g, &kit, 1, 700, 500);
        let up = || {
            with_view(&kit, &g, top, |view| {
                let v = at_state(view, &g, &kit, 0, 700, 500, 0);
                let mut out = None;
                view.edges(v, &[], |u, cost, _| {
                    if view.node_of_state(u) == top {
                        out = Some(cost);
                    }
                });
                out.unwrap()
            })
        };
        let inside = up();
        OFF_GUIDE.with(|c| c.set(Some(0)));
        let free = up();
        OFF_GUIDE.with(|c| c.set(Some(16)));
        let priced = up();
        OFF_GUIDE.with(|c| c.set(None));
        assert_eq!((free, priced), (inside, inside + 16));
    }

    /// The via up costs 16; each notch of the run before it is `2 * SPACE` more.
    const VIA: u64 = 16;

    #[test]
    fn two_vias_a_short_run_apart_pay_the_notch_between_their_pads() {
        let fix = Fix::spaced(0);
        let h = graph(&hop_kit(&fix, 70)).grids[0].h;
        // Down at (500, 500) from `m2`, 200 along the row, up again: the pads (140 wide, a spacing
        // of 100) are 60 apart, and the wire (100 wide) does not fill the strip between them;
        // both vias also go to `m2`, where their pads face each other the same way.
        let back = [(0, 500, 500, h + 1), (1, 500, 500, 0)];
        assert_eq!(via_up(&fix, 70, (700, 500), h, &back), VIA + 4 * SPACE);
        // Pads of the width of the wire leave the gap 100: the spacing.
        assert_eq!(via_up(&fix, 50, (700, 500), h, &back), VIA);
        // Three tracks apart the run is no short run: a plain state, and the pads are no
        // neighbours.
        let far = [
            (0, 900, 500, 0),
            (0, 700, 500, h),
            (0, 500, 500, h + 1),
            (1, 500, 500, 0),
        ];
        assert_eq!(via_up(&fix, 70, (1100, 500), 0, &far), VIA);
    }

    #[test]
    fn two_cuts_of_one_run_pay_the_cut_spacing_table() {
        // The cuts are 60 wide: one track (200) apart they are 140 apart, two tracks 340. The
        // table asks 200. The pads (100 wide) and the metal are legal at both distances.
        let fix = Fix {
            tech: tech_built(true, Some(200)),
            ..Fix::new(0)
        };
        let g = graph(&hop_kit(&fix, 50));
        let h = g.grids[0].h;
        // The search reads at least as far as the table: the cut and its spacing.
        assert!(g.grids[0].reach >= 60 + 200, "{}", g.grids[0].reach);
        let back = [(0, 500, 500, h + 1), (1, 500, 500, 0)];
        assert_eq!(via_up(&fix, 50, (700, 500), h, &back), VIA + 2 * SPACE);
        let back = [(0, 700, 500, h), (0, 500, 500, h + 1), (1, 500, 500, 0)];
        assert_eq!(via_up(&fix, 50, (900, 500), 0, &back), VIA);
        // Without the table the same run is free.
        let plain = Fix::spaced(0);
        let back = [(0, 500, 500, h + 1), (1, 500, 500, 0)];
        assert_eq!(via_up(&plain, 50, (700, 500), h, &back), VIA);
    }

    #[test]
    fn a_cut_of_the_net_one_pitch_from_a_via_site_prices_the_cut_table_of_the_pair() {
        // The cuts are 60 wide: one track (200) apart they are 140 apart, two tracks 340. The
        // table asks 200. The cut of the net was placed by another piece, so no run of the path
        // joins the two.
        let fix = Fix {
            tech: tech_built(true, Some(200)),
            ..Fix::new(0)
        };
        let kit = hop_kit(&fix, 50);
        let cost = |owner: u32, cut_x: i32, site_x: i32| {
            let mut g = graph(&kit);
            let at = Point { x: cut_x, y: 500 };
            g.mark_cut(&kit, 0, super::moved(kit.pairs[0].cut, at), owner);
            let top = node(&g, &kit, 1, site_x, 500);
            with_view(&kit, &g, top, |view| {
                let v = at_state(view, &g, &kit, 0, site_x, 500, 0);
                let mut out = None;
                view.edges(v, &[], |u, cost, _| {
                    if view.node_of_state(u) == top {
                        out = Some(cost);
                    }
                });
                out.unwrap()
            })
        };
        // One pitch from its own cut: the forbidden length, `hop`; its own cut is no conflict.
        assert_eq!(cost(ME, 500, 700), VIA + 2 * SPACE);
        assert_eq!(cost(ME, 500, 300), VIA + 2 * SPACE);
        // Two pitches: the table holds.
        assert_eq!(cost(ME, 500, 900), VIA);
        // The same place is one cut, not a pair.
        assert_eq!(cost(ME, 500, 500), VIA);
        // A cut of another net is a conflict at the spacing price, not a forbidden length.
        assert_eq!(cost(OTHER, 500, 700), VIA + SPACE);
    }

    #[test]
    fn a_via_pad_and_the_jog_after_it_pay_the_notch_between_them() {
        let fix = Fix::spaced(0);
        let h = graph(&hop_kit(&fix, 70)).grids[0].h;
        // Down at (500, 500), along the row to 700, a jog up to row 700, along it to 900 and up
        // again: the first pad is 80 from the jog, which is over its end.
        let back = [
            (0, 700, 700, h),
            (0, 700, 500, h),
            (0, 500, 500, h + 1),
            (1, 500, 500, 0),
        ];
        assert_eq!(via_up(&fix, 70, (900, 700), h, &back), VIA + 2 * SPACE);
        // Pads of the width of the wire face nothing.
        assert_eq!(via_up(&fix, 50, (900, 700), h, &back), VIA);
    }

    #[test]
    fn a_via_after_a_jog_pays_the_notch_between_its_pad_and_the_jog() {
        let fix = Fix::spaced(0);
        let h = graph(&hop_kit(&fix, 70)).grids[0].h;
        // A path from the tree, no via: along the row to 700, a jog up, along row 700 to 900 and
        // a via up there. The pad is 80 from the jog, which is under its side.
        let back = [(0, 700, 700, h), (0, 700, 500, 0)];
        assert_eq!(via_up(&fix, 70, (900, 700), h, &back), VIA + 2 * SPACE);
        // The jog is 600 behind the via, at x = 500 and not at 700: no notch.
        let back = [
            (0, 900, 700, h),
            (0, 700, 700, h),
            (0, 500, 700, h),
            (0, 500, 500, 0),
        ];
        assert_eq!(via_up(&fix, 70, (1100, 700), h, &back), VIA);
    }

    #[test]
    fn a_run_after_a_via_counts_its_wire_for_the_minimum_area() {
        // The rule needs 300 of wire: states of 150, so a run of 200 has one state and misses
        // 150 (the price of 12 over the whole: 16 per 200).
        let fix = Fix::spaced(300);
        let h = graph(&hop_kit(&fix, 50)).grids[0].h;
        let back = [(0, 500, 500, h + 1), (1, 500, 500, 0)];
        assert_eq!(via_up(&fix, 50, (700, 500), h, &back), VIA + 16 * 150 / 200);
    }

    #[test]
    fn a_path_does_not_go_back_by_the_via_it_came_by() {
        // A zigzag over a via up and down hides the first via of a run from the price of the next
        // one, so the edge back to the node the path came from is not offered.
        let fix = Fix::spaced(0);
        let kit = hop_kit(&fix, 50);
        let g = graph(&kit);
        let h = g.grids[0].h;
        let here = node(&g, &kit, 0, 500, 500);
        let up = node(&g, &kit, 1, 500, 500);
        let offered = |back: &[(usize, i32, i32, u32)]| {
            with_view(&kit, &g, up, |view| {
                let states: Vec<u32> = back
                    .iter()
                    .map(|&(l, x, y, k)| at_state(view, &g, &kit, l, x, y, k))
                    .collect();
                let v = at_state(view, &g, &kit, 0, 500, 500, h + 1);
                let mut any = false;
                view.edges(v, &states, |u, _, _| any |= view.node_of_state(u) == up);
                any
            })
        };
        assert_ne!(here, up);
        // Came down from the layer above at this node: no via up again.
        assert!(!offered(&[(1, 500, 500, 0)]));
        // Came along the row: the via up is offered.
        assert!(offered(&[(0, 300, 500, h)]));
    }

    #[test]
    fn a_path_that_stops_at_an_access_pad_pays_the_notch_to_the_via_it_came_by() {
        let fix = Fix::spaced(0);
        let kit = hop_kit(&fix, 70);
        let g = graph(&kit);
        let h = g.grids[0].h;
        let stop = |from_x: i32, pads: &[[Option<Rect>; 2]]| {
            let here = node(&g, &kit, 0, 700, 500);
            with_view_pads(&kit, &g, here, &Extra::default(), pads, &[], |view| {
                let back = [
                    at_state(view, &g, &kit, 0, from_x, 500, h + 1),
                    at_state(view, &g, &kit, 1, from_x, 500, 0),
                ];
                view.stop(at_state(view, &g, &kit, 0, 700, 500, h), &back)
            })
        };
        let pad = [[Some(rect(630, 430, 770, 570)), None]];
        // The access via of the point is 200 from the via the path came by: a notch.
        assert_eq!(stop(500, &pad), Some(2 * SPACE));
        // No pad for the point (it is in the shapes already): no price here.
        assert_eq!(stop(500, &[]), Some(0));
        // A via three tracks away is no neighbour.
        assert_eq!(stop(100, &pad), Some(0));
    }

    #[test]
    fn a_path_that_starts_at_an_access_pad_pays_the_notch_to_its_first_via() {
        let fix = Fix::spaced(0);
        let kit = hop_kit(&fix, 70);
        let g = graph(&kit);
        let h = g.grids[0].h;
        let start = node(&g, &kit, 0, 500, 500);
        let pad = [(start, [Some(rect(430, 430, 570, 570)), None])];
        let top = node(&g, &kit, 1, 700, 500);
        let cost = with_view_pads(&kit, &g, top, &Extra::default(), &[], &pad, |view| {
            // From the pad at (500, 500) along the row to 700 and up.
            let back = [at_state(view, &g, &kit, 0, 500, 500, h + 1)];
            let v = at_state(view, &g, &kit, 0, 700, 500, h);
            let mut out = None;
            view.edges(v, &back, |u, c, _| {
                if view.node_of_state(u) == top {
                    out = Some(c);
                }
            });
            out.unwrap()
        });
        assert_eq!(cost, VIA + 2 * SPACE);
    }

    #[test]
    fn a_path_that_starts_at_a_pad_starts_with_no_area_or_as_after_a_via() {
        let fix = Fix::spaced(300);
        let start = |hops: bool| {
            let mut kit = hop_kit(&fix, 50);
            kit.hops = hops;
            let g = graph(&kit);
            let n = node(&g, &kit, 0, 500, 500);
            let target = node(&g, &kit, 0, 900, 500);
            with_view(&kit, &g, target, |view| {
                let (_, _, _, k) = view.decode(view.start_state(n));
                (k, g.grids[0].h)
            })
        };
        // Without short-run states: the state of no area; with them: the end of a via.
        assert_eq!(start(false).0, 0);
        let (k, h) = start(true);
        assert_eq!(k, h + 1);
    }

    /// The kit of the tests of jogs: [`hop_kit`] with wrong-way steps at every coordinate.
    fn jog_kit(fix: &Fix, half: i32) -> Kit<'_> {
        let mut kit = hop_kit(fix, half);
        kit.layers[0].wrong_way = true;
        kit.ww = crate::detailed::graph::WrongWay { every: 1, near: 0 };
        kit
    }

    /// The cost and the state of the jog from (700, 500) to (700, 700) on `m1` for a path that is
    /// in state `k` there and came by `back`.
    fn jog(fix: &Fix, k: u32, back: &[(usize, i32, i32, u32)]) -> (u64, u32) {
        let kit = jog_kit(fix, 70);
        let g = wrong_way_graph(&kit);
        let target = node(&g, &kit, 0, 700, 700);
        with_view(&kit, &g, target, |view| {
            let states: Vec<u32> = back
                .iter()
                .map(|&(l, x, y, k)| at_state(view, &g, &kit, l, x, y, k))
                .collect();
            let v = at_state(view, &g, &kit, 0, 700, 500, k);
            let mut out = None;
            view.edges(v, &states, |u, cost, _| {
                if view.node_of_state(u) == target {
                    out = Some((cost, view.decode(u).3));
                }
            });
            out.unwrap()
        })
    }

    #[test]
    fn a_jog_after_a_via_pays_the_notch_between_the_pad_and_the_jog_and_the_via_after_it_does_not()
    {
        let fix = Fix::spaced(0);
        let h = graph(&hop_kit(&fix, 70)).grids[0].h;
        let by_via = [(0, 500, 500, h + 1), (1, 500, 500, 0)];
        let from_tree = [(0, 500, 500, 0)];
        let (a, _) = jog(&fix, h, &by_via);
        let (b, _) = jog(&fix, h, &from_tree);
        // The pad at (500, 500) is 80 from the jog at 700.
        assert_eq!(a - b, 2 * SPACE);
        // The via after the jog pays for its own pad against the jog only.
        let back = [
            (0, 700, 700, h),
            (0, 700, 500, h),
            (0, 500, 500, h + 1),
            (1, 500, 500, 0),
        ];
        assert_eq!(via_up(&fix, 70, (900, 700), h, &back), VIA + 2 * SPACE);
        // The first pad is 80 from the jog at 700, which the jog edge priced: the via 400 after
        // the jog does not pay it again.
        let long_run = [
            (0, 900, 700, h),
            (0, 700, 700, h),
            (0, 700, 500, h),
            (0, 500, 500, h + 1),
            (1, 500, 500, 0),
        ];
        assert_eq!(via_up(&fix, 70, (1100, 700), h, &long_run), VIA);
    }

    #[test]
    fn a_jog_starts_a_short_run_whatever_the_area_is() {
        let fix = Fix::spaced(300);
        let h = graph(&hop_kit(&fix, 70)).grids[0].h;
        // After a via, with the area missing, and from the tree with it missing as well.
        let by_via = [(0, 500, 500, h + 1), (1, 500, 500, 0)];
        assert_eq!(jog(&fix, h, &by_via).1, h);
        assert_eq!(jog(&fix, 0, &[(0, 500, 500, 0)]).1, h);
        assert_eq!(jog(&fix, 2, &[(0, 500, 500, 2)]).1, h);
    }

    #[test]
    fn a_step_after_a_run_is_a_short_run_inside_reach_and_has_its_area_beyond_it() {
        let fix = Fix::spaced(300);
        let kit = hop_kit(&fix, 70);
        let g = graph(&kit);
        let grid = &g.grids[0];
        let (i, c500) = g.split(0, node(&g, &kit, 0, 500, 500));
        let (_, c700) = g.split(0, node(&g, &kit, 0, 700, 500));
        let (_, c900) = g.split(0, node(&g, &kit, 0, 900, 500));
        let mut run = Run {
            landing: Landing::Via(1),
            pts: [(i, c500); MAX_BACK + 1],
            n: 1,
        };
        // The reach is the pad (140) and the spacing (100): a step to 700 is inside it.
        assert!(grid.reach > 200 && grid.reach < 400, "{}", grid.reach);
        assert_eq!(NetView::after_run(grid, &run, 0, 200, c700), grid.h);
        // From 700 a step to 900 is 400 from the via: its area is that of the wire, 400 of 150.
        run.pts[0] = (i, c700);
        run.n = 2;
        assert_eq!(NetView::after_run(grid, &run, 0, 200, c900), 2);
        // A run that began in the tree has its area there.
        run.landing = Landing::Tree;
        assert_eq!(NetView::after_run(grid, &run, 2, 200, c900), 2);
    }

    #[test]
    fn a_run_cut_by_the_ancestors_read_has_at_least_its_length_for_the_area() {
        let fix = Fix::spaced(300);
        let kit = hop_kit(&fix, 50);
        let g = graph(&kit);
        let grid = &g.grids[0];
        let (i, c) = g.split(0, node(&g, &kit, 0, 1100, 500));
        let mut run = Run {
            landing: Landing::Cut,
            pts: [(i, c); MAX_BACK + 1],
            n: MAX_BACK + 1,
        };
        for (k, p) in run.pts.iter_mut().enumerate() {
            *p = (i, c - k as u32);
        }
        // 6 steps of about 200: more than the 300 the rule needs.
        assert!(run.length(grid) >= 1000, "{}", run.length(grid));
        assert_eq!(
            NetView::area_state(grid, grid.h, Some(&run)),
            grid.k_area - 1
        );
        // A run that began in the tree has it as well; one by a via has what it measures.
        run.landing = Landing::Via(1);
        run.n = 2;
        assert_eq!(NetView::area_state(grid, grid.h, Some(&run)), 1);
    }

    #[test]
    fn a_run_is_as_long_as_its_segments_not_the_distance_between_its_ends() {
        let fix = Fix::spaced(0);
        let kit = jog_kit(&fix, 50);
        let g = wrong_way_graph(&kit);
        let grid = &g.grids[0];
        let (i0, c0) = g.split(0, node(&g, &kit, 0, 500, 500));
        let (_, c1) = g.split(0, node(&g, &kit, 0, 900, 500));
        let (i2, _) = g.split(0, node(&g, &kit, 0, 900, 700));
        let mut run = Run {
            landing: Landing::Via(1),
            pts: [(i0, c0); MAX_BACK + 1],
            n: 4,
        };
        // Out 400 along the row, a jog of 200, and 400 back: 1000, the ends are 200 apart.
        run.pts[0] = (i2, c0);
        run.pts[1] = (i2, c1);
        run.pts[2] = (i0, c1);
        run.pts[3] = (i0, c0);
        assert_eq!(run.length(grid), 1000);
    }

    #[test]
    fn a_pin_set_gives_the_pad_of_a_point_that_is_not_in_the_shapes_and_none_for_the_preferred_one()
    {
        let fix = Fix::spaced(0);
        let mut kit = hop_kit(&fix, 50);
        let input = super::DetailedInput {
            vias: vec![crate::access::AccessVia {
                name: "v".to_owned(),
                default: true,
                bottom: 0,
                cut: 1,
                top: 2,
                pieces: vec![crate::access::Piece {
                    layer: 0,
                    rect: rect(-70, -70, 70, 70),
                }],
            }],
            ..super::DetailedInput::default()
        };
        let pin = |idx: Vec<u16>| {
            let t = |x| crate::detailed::Terminal {
                at: Point { x, y: 500 },
                layer: 0,
                via: Some(0),
            };
            Term {
                nodes: vec![10, 11],
                pin: Some(0),
                idx,
                pads: vec![true, true],
                pts: vec![t(300), t(700)],
                ..Term::default()
            }
        };
        let x = pin(vec![0, 1]);
        assert_eq!(target_pad(&input, &kit, &x, 0), None);
        assert_eq!(
            target_pad(&input, &kit, &x, 1),
            Some([Some(rect(630, 430, 770, 570)), None])
        );
        // The prices inside a path are off: nothing is looked up.
        kit.hops = false;
        assert_eq!(target_pad(&input, &kit, &x, 1), None);
        kit.hops = true;
        // The nodes a search starts from at a pin pad: the pad of the other point, none for
        // the preferred one, and none where there is no pad.
        let roots = root_pads(&input, &kit, &x, &[10, 11], true, false);
        assert_eq!(
            roots,
            [
                (10, [None, None]),
                (11, [Some(rect(630, 430, 770, 570)), None])
            ]
        );
        let mut no_pad = pin(vec![0, 1]);
        no_pad.pads = vec![false, true];
        assert_eq!(
            root_pads(&input, &kit, &no_pad, &[10, 11], true, false).len(),
            1
        );
        // A tree root has no access via to read: the pad flag is the root's.
        assert_eq!(
            root_pads(&input, &kit, &x, &[5], false, true),
            [(5, [None, None])]
        );
        assert_eq!(root_pads(&input, &kit, &x, &[5], false, false), []);
    }

    #[test]
    fn a_search_starts_at_a_pad_with_no_area_and_in_the_tree_with_its_area() {
        let fix = Fix::spaced(300);
        for hops in [false, true] {
            let mut kit = hop_kit(&fix, 50);
            kit.hops = hops;
            let g = graph(&kit);
            let n = node(&g, &kit, 0, 500, 500);
            let target = node(&g, &kit, 0, 900, 500);
            let grid = &g.grids[0];
            with_view(&kit, &g, target, |view| {
                let k = |at_pad| view.decode(view.source_state(n, at_pad)).3;
                // The tree has the area; a pad has none, or is the end of a via.
                assert_eq!(k(false), grid.k_area - 1, "hops {hops}");
                assert_eq!(k(true), if hops { grid.h + 1 } else { 0 }, "hops {hops}");
            });
        }
    }

    #[test]
    fn the_price_along_a_found_path_is_the_cost_the_search_found() {
        // A path that jogs, goes by vias and stops at a pad, over random marks: the cost of
        // every edge and of the stop, read again along the path with the ancestors it has, adds
        // up to the cost the search reports.
        let fix = Fix::spaced(300);
        let kit = jog_kit(&fix, 70);
        for seed in 0..24u64 {
            let mut g = wrong_way_graph(&kit);
            let mut z = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
            let mut next = |m: u64| {
                z ^= z << 13;
                z ^= z >> 7;
                z ^= z << 17;
                z % m
            };
            for n in 0..g.n_nodes as usize {
                if next(5) == 0 {
                    g.marks.wire_space[n] = OTHER;
                }
                if next(9) == 0 {
                    g.marks.wire_short[n] = OTHER;
                }
                if next(7) == 0 {
                    g.marks.via_space[n] = OTHER;
                }
                if next(7) == 0 {
                    g.marks.via_gap[n] = ME;
                }
            }
            let from = node(&g, &kit, 0, 300, 500);
            let target = node(&g, &kit, 0, 1500, 900);
            let pad = [[Some(rect(1430, 830, 1570, 970)), None]];
            with_view_pads(&kit, &g, target, &Extra::default(), &pad, &[], |view| {
                let mut w = SearchWork::default();
                let start = view.start_state(from);
                let found = w.run(view, [(start, 0)]).unwrap();
                let mut path = vec![found.node];
                while let Some(q) = w.parent(*path.last().unwrap()) {
                    path.push(q);
                }
                path.reverse();
                let mut sum = 0;
                for k in 1..path.len() {
                    let want = view.lookback(path[k - 1]);
                    let back: Vec<u32> = path[..k - 1].iter().rev().take(want).copied().collect();
                    let mut cost = None;
                    view.edges(path[k - 1], &back, |u, c, _| {
                        if u == path[k] {
                            cost = Some(c);
                        }
                    });
                    sum += cost.unwrap();
                }
                let want = view.lookback(found.node);
                let back: Vec<u32> = path[..path.len() - 1]
                    .iter()
                    .rev()
                    .take(want)
                    .copied()
                    .collect();
                sum += view.stop(found.node, &back).unwrap();
                assert_eq!(sum, found.cost, "seed {seed}, path {path:?}");
            });
        }
    }

    #[test]
    fn the_stub_grown_for_the_minimum_area_prices_its_wire_end() {
        let fix = Fix::new(300);
        let kit = fix.kit();
        let mut g = graph(&kit);
        let x = node(&g, &kit, 0, 700, 500);
        let (i, c) = g.split(0, x);
        let len = |view: &NetView<'_>| view.overhead(0, i, c, 0);
        let bare = with_view(&kit, &g, x, |v| len(v));
        assert_eq!(bare, 16 * 300 / 200);
        // The stub reaches 300 up (x = 1000, the node at 1100) or down (400, the node at 300).
        let up = node(&g, &kit, 0, 1100, 500);
        let dn = node(&g, &kit, 0, 300, 500);
        mark(&mut g, up, END_WIRE, true);
        // One side stays free: no price.
        assert_eq!(with_view(&kit, &g, x, |v| len(v)), bare);
        mark(&mut g, dn, END_WIRE, false);
        assert_eq!(with_view(&kit, &g, x, |v| len(v)), bare + SPACE);
    }

    #[test]
    fn a_stub_grown_after_the_window_avoids_the_side_with_an_end_to_end_conflict() {
        let fix = Fix::new(300);
        let kit = fix.kit();
        let mut g = graph(&kit);
        assert!(tip_free(&kit, &g, 0, 500, 1000, true, ME));
        let up = node(&g, &kit, 0, 1100, 500);
        mark(&mut g, up, END_WIRE, true);
        assert!(!tip_free(&kit, &g, 0, 500, 1000, true, ME));
        // The other side and the other owner's own metal do not count.
        assert!(tip_free(&kit, &g, 0, 500, 400, false, ME));
        g.marks.end[up as usize * 6 + END_WIRE * 2 + 1] = ME;
        assert!(tip_free(&kit, &g, 0, 500, 1000, true, ME));
        assert_eq!(g.marks.end[0], EMPTY);
    }
    /// `m1` over `m2`, no spacing rules, no end rules, wrong-way steps on `m1` at every track of
    /// `m2`, factor 3.
    fn wrong_way_fix() -> Fix {
        Fix {
            tech: Tech::new(&[], &[], 1000, 1).0,
            xs: vec![0, 2000],
            need: 0,
        }
    }

    fn wrong_way_kit(fix: &Fix) -> Kit<'_> {
        let mut kit = fix.kit();
        kit.ends = false;
        kit.layers[0].wrong_way = true;
        kit.ww = crate::detailed::graph::WrongWay { every: 1, near: 0 };
        kit
    }

    fn wrong_way_graph(kit: &Kit<'_>) -> WindowGraph {
        let mut g = graph(kit);
        g.finish(kit);
        g
    }

    thread_local! {
        /// The multiples of the cost form of the reference (conflict, marker, shape that is no
        /// net) that the views of a test price with; none: the flat prices of the first pass.
        static COSTS: std::cell::Cell<Option<(u64, u64, u64)>> = const { std::cell::Cell::new(None) };
        /// The prices of the steps off the grid (wrong-way, off-track) and of a via that the
        /// views of a test take, in place of the fixed ones.
        static GRID_PRICES: std::cell::Cell<Option<(u64, u64, u64)>> = const { std::cell::Cell::new(None) };
    }

    /// The cost of the edge from `a` to `b` of the view, or `None` when there is none.
    fn edge_cost(view: &NetView<'_>, a: u32, b: u32) -> Option<u64> {
        let (l, i, c, ..) = view.decode_cls(view.state_of_node(a, 0));
        let v = view.state(l, i, c, 0, 0);
        let mut out = None;
        view.edges(v, &[], |u, cost, _| {
            if view.node_of_state(u) == b {
                out = Some(cost);
            }
        });
        out
    }

    #[test]
    fn a_step_costs_its_length_times_one_plus_the_multiples_of_its_flags_in_the_cost_form_of_the_reference()
     {
        use super::super::graph::FIXED;
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let mut g = wrong_way_graph(&kit);
        let a = node(&g, &kit, 0, 700, 500);
        let b = node(&g, &kit, 0, 900, 500);
        let site = g.grids[0].node(
            g.grids[0].lines.binary_search(&500).unwrap() as u32,
            g.grids[0].coords.binary_search(&700).unwrap() as u32,
        ) as usize;
        COSTS.with(|c| c.set(Some((8, 32, 16))));
        let cost = |g: &WindowGraph, extra: &Extra| {
            with_view_extra(&kit, g, b, extra, |v| edge_cost(v, a, b)).unwrap()
        };
        // A step of one pitch is 16 units.
        let free = cost(&g, &Extra::default());
        assert_eq!(free, 16);
        // The metal of another net (a short mark or a spacing mark, or both: one flag), a shape
        // that is no net, and both kinds of flag add the multiples of the length.
        g.marks.wire_short[site] = OTHER;
        assert_eq!(cost(&g, &Extra::default()), 16 + 16 * 8);
        g.marks.wire_space[site] = OTHER;
        assert_eq!(cost(&g, &Extra::default()), 16 + 16 * 8);
        g.marks.wire_short[site] = FIXED;
        assert_eq!(cost(&g, &Extra::default()), 16 + 16 * (8 + 16));
        g.marks.wire_space[site] = EMPTY;
        assert_eq!(cost(&g, &Extra::default()), 16 + 16 * 16);
        // Its own metal costs nothing.
        g.marks.wire_short[site] = ME;
        assert_eq!(cost(&g, &Extra::default()), 16);
        // A marker count above zero, whatever its size, is one flag.
        let mut extra = Extra {
            wire: vec![0; g.n_nodes as usize],
            ..Extra::default()
        };
        extra.wire[site] = 10;
        assert_eq!(cost(&g, &extra), 16 + 16 * 32);
        extra.wire[site] = 255;
        assert_eq!(cost(&g, &extra), 16 + 16 * 32);
        g.marks.wire_short[site] = OTHER;
        assert_eq!(cost(&g, &extra), 16 + 16 * (8 + 32));
        COSTS.with(|c| c.set(None));
    }

    #[test]
    fn a_crossing_has_the_tracks_of_the_panel_as_stops_and_no_line_made_for_a_point() {
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        // `m1` rows: the tracks 100, 300, ... and the row 580 made for a point.
        let uses: Vec<LayerUse> = (0..2)
            .map(|l| LayerUse {
                used: vec![true],
                forced: if l == 0 { vec![580] } else { Vec::new() },
                coords: Vec::new(),
            })
            .collect();
        let g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
        assert!(g.grids[0].lines.contains(&580));
        let (nodes, price) = super::crossing_stops(&kit, &g, 0, (2000, 400, 800), 580, &[]);
        let rows: Vec<i32> = nodes.iter().map(|&n| g.point_of(&kit, n).1.y).collect();
        assert_eq!(rows, [500, 700]);
        // The net's own line is a stop.
        let (nodes, _) = super::crossing_stops(&kit, &g, 0, (2000, 400, 800), 580, &[580]);
        let rows: Vec<i32> = nodes.iter().map(|&n| g.point_of(&kit, n).1.y).collect();
        assert_eq!(rows, [500, 580, 700]);
        // The distance of each row from the wish, in cost positions.
        let d = |y: i32| kit.pos(y).abs_diff(kit.pos(580)) as u32;
        assert_eq!(price, [d(500), d(700)]);
    }

    #[test]
    fn the_coordinate_of_a_point_is_a_line_of_the_next_layer_only_where_that_layer_has_steps() {
        let fix = wrong_way_fix();
        let at = Point { x: 350, y: 550 };
        let mut kit = fix.kit();
        assert!(kit.layers[0].horizontal);
        let uses = |kit: &Kit<'_>| {
            let mut u: Vec<LayerUse> = kit.layers.iter().map(|_| LayerUse::default()).collect();
            super::force_point(kit, &mut u, 0, at);
            u
        };
        // Without steps on the layer above: no line there, the coordinate stays on the layer.
        kit.layers[1].wrong_way = false;
        let u = uses(&kit);
        assert_eq!(u[0].forced, [550]);
        assert!(u[1].forced.is_empty(), "{:?}", u[1].forced);
        assert_eq!(u[0].coords, [350]);
        // With steps: the line is built, as every line may be used.
        kit.layers[1].wrong_way = true;
        let u = uses(&kit);
        assert_eq!(u[1].forced, [350]);
        assert_eq!(u[0].coords, Vec::<i32>::new());
    }

    #[test]
    fn a_line_that_is_no_way_across_has_no_step_and_no_via_into_it_and_a_forbidden_via_costs_a_short()
     {
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let mut g = wrong_way_graph(&kit);
        let a = node(&g, &kit, 0, 700, 500);
        let b = node(&g, &kit, 0, 500, 500);
        let up = node(&g, &kit, 1, 700, 500);
        assert!(with_view(&kit, &g, b, |v| edge_cost(v, a, b)).is_some());
        let via = with_view(&kit, &g, a, |v| edge_cost(v, up, a)).unwrap();
        // A via at a node of a forbidden site costs a short on top.
        g.forbid_via(a);
        assert_eq!(
            with_view(&kit, &g, a, |v| edge_cost(v, up, a)),
            Some(via + 64)
        );
        // The line of `m1` at y = 500 is no way across: no step along it, no via into it.
        let row = g.grids[0].lines.binary_search(&500).unwrap();
        g.grids[0].usable[row] = false;
        assert_eq!(with_view(&kit, &g, b, |v| edge_cost(v, a, b)), None);
        assert_eq!(with_view(&kit, &g, a, |v| edge_cost(v, up, a)), None);
    }

    #[test]
    fn a_line_that_is_no_track_of_a_layer_that_asks_for_wires_on_tracks_has_a_via_and_no_step_along_it()
     {
        // The point (300, 550) is on a track of `m2` and off the tracks of `m1`, whose rows are
        // 100, 300, 500, 700.
        let at = Point { x: 300, y: 550 };
        let probe = |on_grid: bool| {
            let mut fix = Fix::new(0);
            fix.tech.layers[0].right_way_on_grid =
                on_grid.then_some(sc_db::library::RightWayOnGridOnly { check_mask: false });
            let kit = fix.kit();
            let mut uses: Vec<LayerUse> = kit.layers.iter().map(|_| LayerUse::default()).collect();
            for u in &mut uses {
                u.used = vec![true];
            }
            super::force_point(&kit, &mut uses, 0, at);
            let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
            g.terminal(&kit, 0, at, ME);
            g.finish(&kit);
            let here = node(&g, &kit, 0, 300, 550);
            let next = node(&g, &kit, 0, 500, 550);
            let up = node(&g, &kit, 1, 300, 550);
            let on_track = node(&g, &kit, 0, 300, 500);
            let on_track_next = node(&g, &kit, 0, 500, 500);
            let along = with_view(&kit, &g, next, |v| edge_cost(v, here, next));
            let via = with_view(&kit, &g, up, |v| edge_cost(v, up, here));
            let run = with_view(&kit, &g, on_track_next, |v| {
                edge_cost(v, on_track, on_track_next)
            });
            (along.is_some(), via.is_some(), run.is_some())
        };
        // Without the rule a wire runs on the row of the point.
        assert_eq!(probe(false), (true, true, true));
        // With it the row of the point has the via and no wire; a track keeps its wire.
        assert_eq!(probe(true), (false, true, true));
    }

    #[test]
    fn the_wrong_way_edge_costs_its_length_times_the_factor_and_each_mark_adds_its_price() {
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let mut g = wrong_way_graph(&kit);
        let a = node(&g, &kit, 0, 700, 500);
        let b = node(&g, &kit, 0, 700, 700);
        let far = node(&g, &kit, 0, 700, 900);
        // 200 DBU is one pitch, 16 units: 3 times that.
        assert_eq!(with_view(&kit, &g, b, |v| edge_cost(v, a, b)), Some(48));
        // Both ways, and only to the neighbouring line.
        assert_eq!(with_view(&kit, &g, a, |v| edge_cost(v, b, a)), Some(48));
        assert_eq!(with_view(&kit, &g, far, |v| edge_cost(v, a, far)), None);
        let site = {
            let gr = &g.grids[0];
            let i = gr.lines.binary_search(&500).unwrap();
            let c = gr.coords.binary_search(&700).unwrap();
            i * gr.ww.len() + gr.ww_at[c] as usize
        };
        let priced = |g: &WindowGraph, extra: &Extra| {
            with_view_extra(&kit, g, b, extra, |v| edge_cost(v, a, b)).unwrap()
        };
        g.marks.ww[0].short[site] = OTHER;
        assert_eq!(priced(&g, &Extra::default()), 48 + 64);
        g.marks.ww[0].short[site] = ME;
        assert_eq!(priced(&g, &Extra::default()), 48);
        g.marks.ww[0].short[site] = EMPTY;
        g.marks.ww[0].space[site] = OTHER;
        assert_eq!(priced(&g, &Extra::default()), 48 + SPACE);
        g.marks.ww[0].space[site] = EMPTY;
        g.marks.ww[0].gap[site] = ME;
        assert_eq!(priced(&g, &Extra::default()), 48 + 16);
        g.marks.ww[0].gap[site] = OTHER;
        assert_eq!(priced(&g, &Extra::default()), 48);
        g.marks.ww[0].gap[site] = EMPTY;
        let mut extra = Extra {
            across: vec![vec![0; g.marks.ww[0].short.len()], Vec::new()],
            ..Extra::default()
        };
        extra.across[0][site] = 10;
        assert_eq!(priced(&g, &extra), 48 + 40);
        // The price of the site one coordinate over does not price this step.
        extra.across[0][site] = 0;
        extra.across[0][site + 1] = 10;
        assert_eq!(priced(&g, &extra), 48);
    }

    /// The options of the reference prices: only the wrong-way factor matters.
    fn options_with_factor(factor: u32) -> crate::detailed::DetailedOptions {
        crate::detailed::DetailedOptions {
            window_cost: 1,
            window_min: 1,
            margin: 0,
            via_cost: 4,
            short_cost: 4,
            spacing_cost: 4,
            gap_cost: 1,
            outside_guide: 1,
            min_area_cost: 0,
            wrong_way_factor: factor,
            wrong_way_every: 5,
            wrong_way_near: 4,
            access_points: true,
            access_cost: 0,
            repair_access: false,
            line_ends: true,
            gap_hops: false,
            iterations: 7,
            window_first_pass: true,
        }
    }

    #[test]
    fn a_one_track_jog_is_cheaper_than_keeping_a_short_with_the_prices_of_the_repair() {
        use super::super::repair::prices_of;
        use super::super::strategy::TABLE;
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let mut g = wrong_way_graph(&kit);
        let a = node(&g, &kit, 0, 700, 500);
        let b = node(&g, &kit, 0, 900, 500);
        // The line above and the line below are the same jog away.
        let jogs = [
            (node(&g, &kit, 0, 700, 700), node(&g, &kit, 0, 900, 700)),
            (node(&g, &kit, 0, 700, 300), node(&g, &kit, 0, 900, 300)),
        ];
        let site = g.grids[0].node(
            g.grids[0].lines.binary_search(&500).unwrap() as u32,
            g.grids[0].coords.binary_search(&700).unwrap() as u32,
        ) as usize;
        // The step along the line of `a` runs into the metal of another net.
        g.marks.wire_short[site] = OTHER;
        COSTS.with(|c| c.set(Some((8, 32, 16))));
        let route = |g: &WindowGraph, prices: (u64, u64)| {
            // A via is dear, so that no path goes round the short over the layer above.
            GRID_PRICES.with(|c| c.set(Some((prices.0, prices.1, 64))));
            let found = with_view(&kit, g, b, |view| {
                let s = view.state_of_node(a, 0);
                let mut w = SearchWork::default();
                let found = w.run(view, [(s, 0)]).unwrap();
                let mut seen = Vec::new();
                let mut v = found.node;
                seen.push(view.node_of_state(v));
                while let Some(q) = w.parent(v) {
                    v = q;
                    seen.push(view.node_of_state(v));
                }
                (
                    found.cost,
                    jogs.iter()
                        .any(|j| seen.contains(&j.0) && seen.contains(&j.1)),
                )
            });
            GRID_PRICES.with(|c| c.set(None));
            found
        };
        // The prices of a row of the repair: a jog step is 3 times a step along a track and a
        // short is 9 times, so two jogs and the run beside (3 + 3 + 1 pitches) cost less than
        // the short (9 pitches).
        let p = prices_of(&options_with_factor(12), &TABLE[3]);
        assert_eq!((p.across, p.off_track), (3, 3));
        assert_eq!(route(&g, (p.across, p.off_track)), (7 * 16, true));
        // The first-pass factor of 12 keeps the short: it costs less than two jogs.
        let first = Prices::of(&options_with_factor(12));
        assert_eq!(route(&g, (first.across, first.off_track)), (9 * 16, false));
        COSTS.with(|c| c.set(None));
    }

    #[test]
    fn the_search_with_wrong_way_edges_finds_the_least_cost_of_an_independent_search() {
        // Bellman-Ford over the edges of every state, against the A* of the kernel, on random
        // marks of every kind: the heuristic stays a lower bound with the factor above 1.
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        let mut across_paths = 0;
        for case in 0..40 {
            let mut g = wrong_way_graph(&kit);
            let owner = |r: u64| match r {
                0 => OTHER,
                1 => ME,
                _ => EMPTY,
            };
            for m in &mut g.marks.ww[0].short {
                *m = owner(next(6));
            }
            for m in &mut g.marks.ww[0].space {
                *m = owner(next(5));
            }
            for m in &mut g.marks.ww[0].gap {
                *m = owner(next(5));
            }
            for m in &mut g.marks.wire_space {
                *m = owner(next(4));
            }
            for m in &mut g.marks.via_space {
                *m = owner(next(4));
            }
            let nodes = g.n_nodes as usize;
            let (src, dst) = (next(nodes as u64) as u32, next(nodes as u64) as u32);
            with_view(&kit, &g, dst, |view| {
                let n = g.n_states as usize;
                let mut adj: Vec<Vec<(u32, u64)>> = vec![Vec::new(); n];
                for v in 0..n as u32 {
                    view.edges(v, &[], |u, cost, _| adj[v as usize].push((u, cost)));
                }
                let s = view.state_of_node(src, 0);
                let mut dist = vec![u64::MAX; n];
                dist[s as usize] = 0;
                for _ in 0..n {
                    let mut changed = false;
                    for v in 0..n {
                        if dist[v] == u64::MAX {
                            continue;
                        }
                        for &(u, c) in &adj[v] {
                            if dist[v] + c < dist[u as usize] {
                                dist[u as usize] = dist[v] + c;
                                changed = true;
                            }
                        }
                    }
                    if !changed {
                        break;
                    }
                }
                let t = view.state_of_node(dst, 0);
                let mut w = SearchWork::default();
                let found = w.run(view, [(s, 0)]).unwrap();
                assert_eq!(found.cost, dist[t as usize], "case {case}");
                let mut v = found.node;
                while let Some(q) = w.parent(v) {
                    let (a, b) = (view.node_of_state(v), view.node_of_state(q));
                    let (la, lb) = (g.layer_of(a), g.layer_of(b));
                    let (ia, ca) = g.split(la, a);
                    let (ib, cb) = g.split(lb, b);
                    if la == 0 && lb == 0 && ca == cb && ia != ib {
                        across_paths += 1;
                    }
                    v = q;
                }
            });
        }
        assert!(across_paths > 0, "no optimal path used a wrong-way step");
    }

    /// The edges of every state of `view`, as `(from, to, cost)`.
    fn all_edges(view: &NetView<'_>) -> Vec<Vec<(u32, u64)>> {
        let n = view.states;
        let mut adj: Vec<Vec<(u32, u64)>> = vec![Vec::new(); n];
        for v in 0..n as u32 {
            view.edges(v, &[], |u, cost, h| {
                // The heuristic is consistent on this edge, and the edge hands the same value as
                // the function.
                assert_eq!(h, view.heuristic(u));
                assert!(
                    view.heuristic(v) <= cost + h,
                    "inconsistent edge {v} -> {u}: {} > {cost} + {h}",
                    view.heuristic(v)
                );
                adj[v as usize].push((u, cost));
            });
        }
        adj
    }

    #[test]
    fn the_heuristic_with_the_track_change_and_the_stop_price_is_consistent_and_least_cost() {
        // Random marks of every kind on a graph with wrong-way steps; random source, target on
        // either layer and stop price. On every edge `h(v) <= c + h(u)`, at every state of the
        // target `h <= stop price`, and the search with the heuristic costs what a search with
        // no heuristic (Dijkstra, by the same edges) costs.
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        let mut tight = 0;
        for case in 0..60 {
            let mut g = wrong_way_graph(&kit);
            let owner = |r: u64| match r {
                0 => OTHER,
                1 => ME,
                _ => EMPTY,
            };
            for m in &mut g.marks.ww[0].short {
                *m = owner(next(6));
            }
            for m in &mut g.marks.ww[0].space {
                *m = owner(next(5));
            }
            for m in &mut g.marks.wire_space {
                *m = owner(next(4));
            }
            for m in &mut g.marks.via_space {
                *m = owner(next(4));
            }
            let nodes = g.n_nodes as usize;
            let (src, dst) = (next(nodes as u64) as u32, next(nodes as u64) as u32);
            let stop = [0, 5, 40][next(3) as usize];
            with_view_full(
                &kit,
                &g,
                dst,
                &Extra::default(),
                &[],
                &[],
                (stop, Some([16, 40, 70][next(3) as usize])),
                |view| {
                    let adj = all_edges(view);
                    let t = view.state_of_node(dst, 0);
                    assert!(view.heuristic(t) <= u64::from(stop), "case {case}");
                    let s = view.state_of_node(src, 0);
                    let mut dist = vec![u64::MAX; adj.len()];
                    dist[s as usize] = 0;
                    loop {
                        let mut changed = false;
                        for v in 0..adj.len() {
                            if dist[v] == u64::MAX {
                                continue;
                            }
                            for &(u, c) in &adj[v] {
                                if dist[v] + c < dist[u as usize] {
                                    dist[u as usize] = dist[v] + c;
                                    changed = true;
                                }
                            }
                        }
                        if !changed {
                            break;
                        }
                    }
                    let mut w = SearchWork::default();
                    let found = w.run(view, [(s, 0)]).unwrap();
                    assert_eq!(
                        found.cost,
                        dist[t as usize] + u64::from(stop),
                        "case {case}"
                    );
                    tight += u64::from(view.heuristic(s) > view.plain(s));
                },
            );
        }
        assert!(tight > 10, "the new terms were rarely in play: {tight}");
    }

    #[test]
    fn the_heuristic_of_several_terminals_is_consistent_and_least_cost() {
        // Two to `FULL_AIMS + 3` terminals (more than `FULL_AIMS`, so the shared aim of the rest is in
        // play), random stop prices, marks of every kind. On every edge `h(v) <= c + h(u)`, at
        // every terminal `h <= stop price`, and the search costs the least of
        // `distance + stop price` over the terminals, by Bellman-Ford over the same edges.
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        let mut shared = 0;
        let mut tighter = 0;
        for case in 0..60 {
            let mut g = wrong_way_graph(&kit);
            let owner = |r: u64| match r {
                0 => OTHER,
                1 => ME,
                _ => EMPTY,
            };
            for m in &mut g.marks.ww[0].short {
                *m = owner(next(6));
            }
            for m in &mut g.marks.wire_space {
                *m = owner(next(4));
            }
            for m in &mut g.marks.via_space {
                *m = owner(next(4));
            }
            let nodes = g.n_nodes as usize;
            let src = next(nodes as u64) as u32;
            let n_terms = 2 + next(super::FULL_AIMS as u64 + 2) as usize;
            let mut terms: Vec<(u32, u32)> = Vec::new();
            while terms.len() < n_terms {
                let n = next(nodes as u64) as u32;
                if n != src && terms.iter().all(|t| t.0 != n) {
                    terms.push((n, [0, 5, 40][next(3) as usize]));
                }
            }
            shared += usize::from(n_terms > super::FULL_AIMS);
            with_view_multi(
                &kit,
                &g,
                &terms,
                &Extra::default(),
                &[],
                &[],
                Some([16, 40, 70][next(3) as usize]),
                |view| {
                    assert_eq!(view.more.len(), (n_terms - 1).min(super::FULL_AIMS));
                    let adj = all_edges(view);
                    for &(n, stop) in &terms {
                        let t = view.state_of_node(n, 0);
                        assert!(view.heuristic(t) <= u64::from(stop), "case {case}");
                    }
                    let s = view.state_of_node(src, 0);
                    let mut dist = vec![u64::MAX; adj.len()];
                    dist[s as usize] = 0;
                    loop {
                        let mut changed = false;
                        for v in 0..adj.len() {
                            if dist[v] == u64::MAX {
                                continue;
                            }
                            for &(u, c) in &adj[v] {
                                if dist[v] + c < dist[u as usize] {
                                    dist[u as usize] = dist[v] + c;
                                    changed = true;
                                }
                            }
                        }
                        if !changed {
                            break;
                        }
                    }
                    let least = terms
                        .iter()
                        .filter_map(|&(n, stop)| {
                            let d = dist[view.state_of_node(n, 0) as usize];
                            (d != u64::MAX).then(|| d + u64::from(stop))
                        })
                        .min();
                    let mut w = SearchWork::default();
                    let found = w.run(view, [(s, 0)]);
                    assert_eq!(found.map(|f| f.cost), least, "case {case}");
                    tighter += u64::from(view.heuristic(s) > view.plain(s));
                },
            );
        }
        assert!(shared > 0, "the shared aim was rarely in play: {shared}");
        assert!(tighter > 10, "the new terms were rarely in play: {tighter}");
    }

    #[test]
    fn two_terminals_on_two_tracks_of_one_layer_pop_far_fewer_states_with_their_own_bounds() {
        // met2 is vertical with no wrong-way steps: from a node on its own column, the two
        // terminals are on other columns and each needs two vias, which the distance alone does
        // not know. The bound of each terminal knows it (the least over them is the bound).
        let fix = Fix::new(0);
        let kit = fix.kit();
        let g = graph(&kit);
        let a = node(&g, &kit, 1, 300, 1100);
        let terms = [
            (node(&g, &kit, 1, 1500, 1100), 0),
            (node(&g, &kit, 1, 1700, 900), 0),
        ];
        let pops = |tracks: bool| {
            with_view_multi(
                &kit,
                &g,
                &terms,
                &Extra::default(),
                &[],
                &[],
                tracks.then_some(16),
                |view| {
                    let mut w = SearchWork::default();
                    let found = w.run(view, [(view.state_of_node(a, 0), 0)]).unwrap();
                    (found.cost, w.pops)
                },
            )
        };
        let ((c0, old), (c1, new)) = (pops(false), pops(true));
        assert_eq!(c0, c1, "the least cost is the same");
        assert!(new * 2 <= old, "pops {old} -> {new}");
    }

    #[test]
    fn a_pair_on_one_layer_and_two_tracks_pops_far_fewer_states_with_the_track_change() {
        // met2 is vertical with no wrong-way steps: two nodes on different columns of it need two
        // vias, which the distance alone does not know.
        let fix = Fix::new(0);
        let kit = fix.kit();
        let g = graph(&kit);
        let (a, b) = (node(&g, &kit, 1, 300, 1100), node(&g, &kit, 1, 1500, 1100));
        let pops = |tracks: bool| {
            with_view_full(
                &kit,
                &g,
                b,
                &Extra::default(),
                &[],
                &[],
                (0, tracks.then_some(16)),
                |view| {
                    let mut w = SearchWork::default();
                    let found = w.run(view, [(view.state_of_node(a, 0), 0)]).unwrap();
                    (found.cost, w.pops)
                },
            )
        };
        let ((c0, old), (c1, new)) = (pops(false), pops(true));
        assert_eq!(c0, c1, "the least cost is the same");
        assert!(new * 2 <= old, "pops {old} -> {new}");
    }

    /// A met1 access pad, a wrong-way step to the neighbouring track and a via up, on a layer
    /// whose polygons must hold 120000 square units: the polygon is below it, and what the fix
    /// adds lies on a track, never along the step between two tracks.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "a hand-made technology, input and route in one test"
    )]
    fn the_minimum_area_of_a_pad_and_a_step_grows_a_wire_on_a_track() {
        use sc_db::library::Direction;

        use super::super::{DetailedInput, DetailedLayer, DetailedNet, Terminal};
        use super::{RoutedVia, Router, fix_min_area};
        use crate::access::{AccessVia, Piece};

        let layer = |name: &str, kind, direction| Layer {
            name: name.to_owned(),
            kind,
            direction,
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let layers = vec![
            layer("m1", LayerKind::Routing, Some(Direction::Horizontal)),
            layer("v1", LayerKind::Cut, None),
            layer("m2", LayerKind::Routing, Some(Direction::Vertical)),
        ];
        let mut rules = vec![LayerRules::default(); 3];
        rules[0].area_um2 = Some(120_000.0 / 1e6);
        let tech = Tech::new(&layers, &rules, 1000, 1).0;
        let fix = Fix {
            tech,
            xs: vec![0, 2000],
            need: 0,
        };
        let mut kit = fix.kit();
        kit.ends = false;
        let g = graph(&kit);
        let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
        let pad = rect(-50, -50, 50, 50);
        let input = DetailedInput {
            xs: fix.xs.clone(),
            ys: fix.xs.clone(),
            layers: vec![
                DetailedLayer {
                    lib: 0,
                    horizontal: true,
                    width: 100,
                    tracks: tracks.clone(),
                },
                DetailedLayer {
                    lib: 2,
                    horizontal: false,
                    width: 100,
                    tracks,
                },
            ],
            vias: vec![AccessVia {
                name: "v1".to_owned(),
                default: true,
                bottom: 0,
                cut: 1,
                top: 2,
                pieces: vec![
                    Piece {
                        layer: 0,
                        rect: pad,
                    },
                    Piece {
                        layer: 1,
                        rect: rect(-30, -30, 30, 30),
                    },
                    Piece {
                        layer: 2,
                        rect: pad,
                    },
                ],
            }],
            nets: Vec::new(),
        };
        let net = DetailedNet {
            id: 1,
            terminals: vec![Terminal {
                at: Point { x: 300, y: 500 },
                layer: 0,
                via: Some(0),
            }],
            wires: Vec::new(),
            vias: Vec::new(),
            alts: Vec::new(),
        };
        let mut router = Router {
            kit: &kit,
            input: &input,
            graph: g,
            prices: Prices {
                via: 4,
                short: 64,
                fixed: super::FIXED_ONE,
                space: 16,
                gap: 16,
                hop: 2 * SPACE,
                min_area: 8,
                outside: 1,
                across: 3,
                off_track: 4,
                off_guide_via: 4,
                access: 0,
                per_length: false,
                drc: 0,
                marker: 0,
                fixed_mult: 0,
            },
            rect: rect(0, 0, 2000, 2000),
        };
        // The step is the only wire: the longest, and across the layer.
        let mut wires = vec![RoutedWire {
            layer: 0,
            a: Point { x: 300, y: 500 },
            b: Point { x: 300, y: 700 },
        }];
        let vias = [RoutedVia {
            via: 0,
            at: Point { x: 300, y: 700 },
        }];
        let grown = fix_min_area(&mut router, &net, &[0], &[], &[], &mut wires, &vias);
        assert_eq!(grown, 1, "{wires:?}");
        assert_eq!(wires.len(), 2, "{wires:?}");
        let added = wires[1];
        assert_eq!(added.layer, 0);
        assert_eq!(added.a.y, added.b.y, "along the layer: {added:?}");
        assert_eq!((added.a.y - 100) % 200, 0, "on a track: {added:?}");
    }

    /// The cost of the wrong-way step at the coordinate of a terminal off the tracks, taken by the
    /// net `ME`, when the terminal belongs to the net `owner`.
    fn private_step(owner: u32) -> Option<u64> {
        let fix = wrong_way_fix();
        let mut kit = wrong_way_kit(&fix);
        kit.layers[1].wrong_way = true;
        kit.ww = crate::detailed::graph::WrongWay {
            every: 1000,
            near: 1,
        };
        let at = Point { x: 350, y: 550 };
        let mut uses: Vec<LayerUse> = (0..2)
            .map(|_| LayerUse {
                used: vec![true],
                forced: Vec::new(),
                coords: Vec::new(),
            })
            .collect();
        super::force_point(&kit, &mut uses, 0, at);
        let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
        g.terminal(&kit, 0, at, owner);
        g.finish(&kit);
        let (a, b) = (node(&g, &kit, 0, 350, 550), node(&g, &kit, 0, 350, 700));
        with_view(&kit, &g, b, |v| edge_cost(v, a, b))
    }

    #[test]
    fn the_wrong_way_step_at_the_point_of_a_terminal_is_for_its_own_net_only() {
        assert!(private_step(ME).is_some(), "the owner has no step");
        assert_eq!(private_step(OTHER), None);
    }
}
