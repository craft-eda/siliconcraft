//! The search of a clip: one tree growth per net on the graph of the clip, with the costs of
//! section IV-A of Dr. CU (G. Chen, C.-W. Pui, H. Li, E. F. Y. Young, IEEE TCAD 2020, doi
//! 10.1109/TCAD.2019.2927542).
//!
//! **Costs.** A wire step costs its length, in units of 1/16 of the smallest track pitch, times
//! one plus the multiples of the flags it meets (the prices of the row of the table, see
//! `Prices`), and the length again times `outside_guide` where its far end is outside the guide
//! of the net on that layer. A via costs the length of four pitches of its upper layer plus the same prices of its
//! site. The search never leaves the box of the clip.
//!
//! **Line ends.** After the search, metal is lengthened past its cuts where a line end
//! enclosure rule asks for it (`fix_line_ends`), before the areas are settled.
//!
//! **Minimum area.** The search does not see the minimum area. The polygons of the routes of a
//! clip are settled after the search: one below the rule grows at a wire end, on the side with
//! room or the cheaper side by the shape costs (`fix_min_area`).
//!
//! **Memory.** The graph and the marks of the clip, 20 bytes per node and 8 more, on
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

use craft_core::dsu::Dsu;
use craft_core::geom::{Point, Rect};
use sc_drc::{Class, Engine, Owner};

use super::counters::Counters;
use super::graph::{
    EMPTY, FIXED, HELD, Kit, LayerUse, NONE, OBSTRUCT, WindowGraph, crossing, is_block, is_fixed,
    is_own, pin_mark, supply_mark,
};
use super::via_only::{near, patch_ok, via_ok, wire_ok};
use super::{DetailedInput, DetailedOptions, RoutedVia, RoutedWire, Terminal, ViaOnlyPin};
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
    /// The factor of every conflict with an owner that is no net (`FIXED`: an obstruction, a
    /// blockage, a pin no net owns; connected pins and supply wiring belong to a net), in
    /// units of `FIXED_ONE` (`ggFixedShapeCost_` against `ggDRCCost_` in the reference).
    pub fixed: u64,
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
    /// The prices the options set; the rows of the table set the others (`prices_of`).
    pub fn of(o: &DetailedOptions) -> Prices {
        Prices {
            via: 0,
            short: 0,
            space: 0,
            fixed: FIXED_ONE,
            outside: u64::from(o.outside_guide),
            across: u64::from(o.wrong_way_factor),
            off_track: 1 + u64::from(o.wrong_way_factor),
            off_guide_via: 0,
            access: u64::from(o.access_cost) * 16,
            per_length: false,
            drc: 0,
            marker: 0,
            fixed_mult: 0,
        }
    }
}

/// What a search aims at: the terminal it must end at, in cost positions, with the three prices
/// the heuristic knows beyond the distance.
///
/// **The bound.** For a state `s`, `h(s)` is the sum of
///
/// 1. the distance to the box of the aim along both axes, at least the length of every path;
/// 2. `via` per layer between the layer of `s` and the layers of the aim;
/// 3. the track change: on the aim layer, when `s` is on a line that no node of the aim is on,
///    `min(2 * via, (across - 1) * d)` with `d` the distance to the nearest line of the aim
///    (`2 * via` on a layer without wrong-way steps, 0 when the factor is below 2);
/// 4. the least price of stopping at a node of the aim (`min_price`).
///
/// **Admissible.** The path ends at a node of the aim, on the aim layer, on one of its lines. The
/// line of a path changes by wrong-way steps only (cost `across` per unit, one unit of it is in
/// the distance) or by a via away and a via back (cost at least `2 * via`, the run between them is
/// in the distance). Stopping costs at least the price of the node it stops at.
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
/// - the marks and markers only add to the cost of an edge and do not enter `h`;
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
/// least of theirs, without a track change. Each term of it is at most the term of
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
    /// The lowest and the highest layer of the nodes of the aim.
    layers: (i64, i64),
    /// The least price of stopping at a candidate node.
    min_price: u64,
    /// The aim layer when the aim is one terminal on one layer, and the sorted line positions of
    /// its nodes: the track change is counted then.
    line_layer: Option<usize>,
    lines: Vec<i64>,
}

impl Aim {
    /// A single node at (`x`, `y`) on layer `l`.
    #[cfg(test)]
    fn point(x: i64, y: i64, l: i64) -> Aim {
        Aim {
            x: (x, x),
            y: (y, y),
            layers: (l, l),
            ..Aim::default()
        }
    }

    #[inline]
    fn axis(v: i64, (lo, hi): (i64, i64)) -> u64 {
        (lo - v).max(v - hi).max(0).unsigned_abs()
    }

    #[inline]
    fn dx(&self, v: i64) -> u64 {
        Aim::axis(v, self.x)
    }

    #[inline]
    fn dy(&self, v: i64) -> u64 {
        Aim::axis(v, self.y)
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

/// The search of one piece over the shared graph.
struct NetView<'a> {
    kit: &'a Kit<'a>,
    /// For the geometry of the vias when `only` holds a pin.
    input: &'a DetailedInput,
    /// The pins of the net near the box of the search that are reached by a via inside them
    /// only.
    only: &'a [ViaOnlyPin],
    /// The terminal nodes of kept metal that touch one of them (a patch past a clip edge): a
    /// step or a via at such a node is taken, so the search can leave that metal.
    kept: &'a [u32],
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
    /// Per node what stopping there costs.
    price: &'a [u32],
    /// The marker prices of the window.
    extra: &'a Extra,
    /// The cuts the net has already.
    own: OwnCuts<'a>,
    nodes: usize,
    ring: usize,
}

/// The cuts a net has before a search, as the via sites too close to one of them. The marks of a
/// net are free to it, so they do not hold this.
#[derive(Clone, Copy, Default)]
struct OwnCuts<'a> {
    /// A layer of the range has a rule between the cuts of one net.
    ruled: bool,
    /// Per via site (the node of its lower layer) the epoch at which it is too close; may be
    /// empty.
    near: &'a [u32],
    epoch: u32,
}

/// The marker prices of a window, per node: the wire step to the next coordinate and the via
/// site, from the violations and their history over it. Empty vectors cost nothing.
#[derive(Clone, Debug, Default)]
pub(super) struct Extra {
    pub wire: Vec<u32>,
    pub via: Vec<u32>,
    /// Per layer the price of each wrong-way site; empty without.
    pub across: Vec<Vec<u32>>,
    /// The counts above zero, as (array, index): 0 `wire`, 1 `via`, `2 + l` layer `l` of
    /// `across`. Each count is listed once while it is above zero, so a decay touches only these.
    pub on: Vec<(u32, u32)>,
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
    /// (layer, line, coordinate) of a grid node.
    #[inline]
    fn decode(&self, v: u32) -> (usize, u32, u32) {
        debug_assert!(v < self.g.n_nodes, "a pin node has no layer");
        let l = self.g.layer_of(v);
        let (i, c) = self.g.split(l, v);
        (l, i, c)
    }

    /// The grid node of line `i` and coordinate `c` of layer `l`.
    #[inline]
    fn node_at(&self, l: usize, i: u32, c: u32) -> u32 {
        self.g.grids[l].node(i, c)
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
        self.layer_h_at(a, l as i64)
    }

    /// [`Self::layer_h`] for the layer `l`, which is one below its layer for a pin node
    /// ([`Self::pin_level`]): -1 below the first layer of the range.
    #[inline]
    fn layer_h_at(&self, a: &Aim, l: i64) -> u64 {
        let (lo, hi) = a.layers;
        // The vias between the layer and the nearest layer of the aim: the via below layer `k`
        // (from `k - 1`, the pin level for `k = 0`) is as long as the pitch of layer `k`.
        let via = |k: i64| self.kit.via_scale(self.prices.via, k as usize);
        if l < lo {
            (l + 1..=lo).map(via).sum()
        } else if l > hi {
            (hi + 1..=l).map(via).sum()
        } else {
            0
        }
    }

    /// The pin node `v` is, if it is one.
    #[inline]
    fn pin_of(&self, v: u32) -> Option<usize> {
        (v >= self.g.n_nodes).then(|| (v - self.g.n_nodes) as usize)
    }

    /// The layer the access via of pin node `k` leaves: one below the layer it lands on. It is a
    /// layer of the range for a pin there that only a via may reach.
    #[inline]
    fn pin_level(&self, k: usize) -> i64 {
        i64::from(self.g.pins.nodes[k].layer) - 1
    }

    /// The heuristic of the pin node `k`: the bound of each aim from the layer below it.
    #[inline]
    fn pin_h(&self, k: usize) -> u64 {
        let at = self.g.pins.nodes[k].at;
        let (x, y) = (self.kit.pos(at.x), self.kit.pos(at.y));
        let l = self.pin_level(k);
        let one = |a: &Aim| a.dx(x) + a.dy(y) + self.layer_h_at(a, l) + a.min_price;
        self.more.iter().fold(one(&self.aim), |m, a| m.min(one(a)))
    }

    /// The part of the heuristic of the pin node `k` that is no price: the distance to the nearest
    /// aim.
    #[inline]
    fn pin_plain(&self, k: usize) -> u64 {
        let at = self.g.pins.nodes[k].at;
        let a = &self.aim;
        a.dx(self.kit.pos(at.x)) + a.dy(self.kit.pos(at.y)) + self.layer_h_at(a, self.pin_level(k))
    }

    /// The price of the access via of pin node `k`, up or down: its length times one grid
    /// multiple off the tracks, and the marks of its pads and the markers over it.
    #[inline]
    fn pin_via(&self, k: usize) -> u64 {
        let p = &self.g.pins.nodes[k];
        let m = &self.g.marks.pin[k];
        let via = self.kit.via_scale(self.prices.via, usize::from(p.layer));
        let len = if p.off_grid {
            via * self.prices.off_track
        } else {
            via
        };
        len + self.site(
            usize::from(p.layer),
            via,
            m.short,
            m.space,
            self.extra.via(self.g.n_nodes as usize + k),
        )
    }

    /// The part of the heuristic of the aim `a` that depends on the line only (not on the
    /// position along it): the track change and the stop price. See [`Aim`].
    #[inline]
    fn line_h(&self, a: &Aim, l: usize, line: i64) -> u64 {
        let mut h = a.min_price;
        if a.line_layer == Some(l) {
            let d = a.line_gap(line);
            if d > 0 {
                let upper = (l + 1 < self.kit.layers.len()).then(|| l + 1);
                let via = upper.map_or(self.kit.via_scale(self.prices.via, l), |u| {
                    self.kit
                        .via_scale(self.prices.via, l)
                        .min(self.kit.via_scale(self.prices.via, u))
                });
                let via2 = 2 * via;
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
        if let Some(k) = self.pin_of(v) {
            return self.pin_plain(k);
        }
        let (l, i, c) = self.decode(v);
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

    /// The price of a via of the pair `pair` at the node `v`, `site` its via site, when its cut is
    /// too close to a cut of the net itself: one the net had before this search, or the cut of a
    /// via among the last nodes `back` of the path to `v`. It is that of a conflict with the metal
    /// of a net.
    #[inline]
    fn own_cut(&self, pair: usize, site: usize, v: u32, back: &[u32], via: u64) -> u64 {
        if !self.own.ruled
            || !(self.own.near.get(site) == Some(&self.own.epoch) || self.hop(pair, v, back))
        {
            return 0;
        }
        if self.prices.per_length {
            via * self.prices.drc
        } else {
            self.prices.space
        }
    }

    /// True when the path `back` to the node `v` came by a via of the pair `pair` whose cut is too
    /// close to that of a via of the pair at `v`: a hop over a neighbouring layer. The vias of
    /// another cut layer with a `LAYER` spacing table count too, and so does the access via the
    /// path starts at.
    fn hop(&self, pair: usize, v: u32, back: &[u32]) -> bool {
        let p = &self.kit.pairs[pair];
        let here = moved(p.cut, self.g.point_of(self.kit, v).1);
        self.path_clash((p.cut_lib, here), Some(pair), v, back)
    }

    /// The price of the access via of pin node `pin` below the node `v` when its cut is too close
    /// to a cut of a via of the path `back` to `v` on another cut layer: the path ends at the
    /// pin, whose cut no stamp holds yet.
    #[inline]
    fn own_pin_cut(&self, pin: usize, v: u32, back: &[u32]) -> u64 {
        let clash = self.own.ruled
            && self.g.pins.nodes[pin]
                .cut
                .filter(|c| self.kit.tech.cut_partners(c.lib.into()) != [None, None])
                .is_some_and(|c| self.path_clash((c.lib, c.rect), None, v, back));
        if !clash {
            0
        } else if self.prices.per_length {
            self.kit.via_scale(self.prices.via, 0) * self.prices.drc
        } else {
            self.prices.space
        }
    }

    /// True when the cut `here` of the net is too close to the cut of a via of the path `back` to
    /// the node `v`: of the pair `pair`, or of a cut layer with a `LAYER` spacing table with it.
    fn path_clash(
        &self,
        (lib, here): (u16, Rect),
        pair: Option<usize>,
        v: u32,
        back: &[u32],
    ) -> bool {
        let lib = usize::from(lib);
        let clash = |other: u16, cut: Rect| {
            self.kit
                .tech
                .own_cuts_clash_on((lib, here), (other.into(), cut))
        };
        let mut last = v;
        for &b in back {
            if let Some(k) = self.pin_of(b) {
                // The cut of the access via from below the range, of another cut layer.
                return self.g.pins.nodes[k]
                    .cut
                    .is_some_and(|c| usize::from(c.lib) != lib && clash(c.lib, c.rect));
            }
            let (l0, l1) = (self.g.layer_of(last), self.g.layer_of(b));
            if l0 != l1 {
                let q = &self.kit.pairs[l0.min(l1)];
                if (Some(l0.min(l1)) == pair
                    || self.kit.tech.own_cut_layers_ruled(lib, q.cut_lib.into()))
                    && clash(q.cut_lib, moved(q.cut, self.g.point_of(self.kit, b).1))
                {
                    return true;
                }
            }
            last = b;
        }
        false
    }

    /// The price of a via site that is forbidden (a planar access point off the tracks): a short,
    /// at the routed price, as it is no conflict with a shape.
    #[inline]
    fn blocked_via(&self) -> u64 {
        self.prices.short
    }
}

impl NetView<'_> {
    /// True when a step of layer `l` between two (line, coordinate) pairs stays off the pins of
    /// `only`.
    #[inline]
    fn step_ok(&self, l: usize, a: (u32, u32), b: (u32, u32)) -> bool {
        if self.only.is_empty() {
            return true;
        }
        let node = |(i, c): (u32, u32)| self.g.grids[l].node(i, c);
        let at = |p: (u32, u32)| self.g.point_of(self.kit, node(p)).1;
        wire_ok(self.kit, self.only, l, at(a), at(b))
            || self.kept.contains(&node(a))
            || self.kept.contains(&node(b))
    }

    /// True when the via of the pair `pair` may be at the point of (line, coordinate) of layer
    /// `l`.
    #[inline]
    fn pair_ok(&self, pair: usize, l: usize, i: u32, c: u32) -> bool {
        if self.only.is_empty() {
            return true;
        }
        let node = self.g.grids[l].node(i, c);
        let at = self.g.point_of(self.kit, node).1;
        let via = self.kit.pairs[pair].via;
        via_ok(self.kit, self.input, self.only, via, at) || self.kept.contains(&node)
    }

    /// True when the access via of pin node `p` may be used.
    #[inline]
    fn access_ok(&self, p: usize) -> bool {
        if self.only.is_empty() {
            return true;
        }
        let n = &self.g.pins.nodes[p];
        via_ok(self.kit, self.input, self.only, n.via, n.at)
    }
}

impl SearchGraph for NetView<'_> {
    fn nodes(&self) -> usize {
        self.nodes
    }

    fn ring(&self) -> usize {
        self.ring
    }

    #[inline]
    fn heuristic(&self, v: u32) -> u64 {
        if let Some(k) = self.pin_of(v) {
            return self.pin_h(k);
        }
        let (l, i, c) = self.decode(v);
        let g = &self.g.grids[l];
        self.h_at(l, g.pos_line[i as usize], g.pos_coord[c as usize])
    }

    /// One ancestor: the node the best path came from, which an edge never goes back to
    /// (`isExpandable` of the reference refuses the reverse of the last direction). With a rule
    /// between the cuts of one net as many as the search hands out, for the vias among them.
    #[inline]
    fn lookback(&self, v: u32) -> usize {
        if self.pin_of(v).is_some() {
            0
        } else if self.own.ruled {
            MAX_BACK
        } else {
            1
        }
    }

    #[inline]
    fn stop(&self, v: u32, _back: &[u32]) -> Option<u64> {
        if self.target[v as usize] != self.epoch {
            return None;
        }
        // A pin node pays for its access via on the edge into it and stops at its price.
        Some(u64::from(self.price[v as usize]))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the steps, the two vias and the wrong-way steps in order"
    )]
    fn edges(&self, v: u32, back: &[u32], mut f: impl FnMut(u32, u64, u64)) {
        // A pin node has one edge: the access via up to the grid node above it.
        if let Some(p) = self.pin_of(v) {
            if !self.access_ok(p) {
                return;
            }
            let pin = &self.g.pins.nodes[p];
            let l = usize::from(pin.layer);
            let (i, c) = self.g.split(l, pin.node);
            let g = &self.g.grids[l];
            f(
                self.node_at(l, i, c),
                self.pin_via(p),
                self.h_at(l, g.pos_line[i as usize], g.pos_coord[c as usize]),
            );
            return;
        }
        let (l, i, c) = self.decode(v);
        let g = &self.g.grids[l];
        // The node the best path came from: no edge goes back to it.
        let from = back
            .first()
            .filter(|&&b| self.pin_of(b).is_none())
            .map(|&b| {
                let (bl, bi, bc) = self.decode(b);
                (bl, bi, bc)
            });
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
        // Per aim: the part of the bound that is the same along the line, and the interval of
        // the aim along it.
        let mut along = [(0u64, 0i64, 0i64); FULL_AIMS + 1];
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
                (base, a.x.0, a.x.1)
            } else {
                (base, a.y.0, a.y.1)
            };
        }
        let h_along = |pc: i64| {
            let mut m = u64::MAX;
            for &(base, lo, hi) in &along[..n_aims] {
                m = m.min(base + Aim::axis(pc, (lo, hi)));
            }
            m
        };
        // The nodes of the line: `row + coordinate`.
        let row = g.node(i, 0);
        // A step to coordinate `$to_c`, whose marks are at node `$mark` (a macro, so that the
        // callback is called without a dynamic dispatch).
        macro_rules! step {
            ($to_c:expr, $mark:expr) => {{
                let (to_c, mark) = ($to_c, $mark);
                if from != Some((l, i, to_c)) && self.step_ok(l, (i, c), (i, to_c)) {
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
                    f(row + to_c, cost, h_along(pc));
                }
            }};
        }
        // A line that is no track of a layer with `LEF58_RIGHTWAYONGRIDONLY` is a place for a
        // via (the access point) and no wire runs along it.
        let along = !(g.off_track[i as usize] && self.kit.on_grid(l));
        if along && c + 1 < r_c1 {
            step!(c + 1, node);
        }
        if along && c > r_c0 {
            step!(c - 1, node - 1);
        }
        // A path does not go back by the via it came by: the detour is no wire, and the zigzag
        // that follows hides the run (and the first via of it) from the price of the next via.
        // A via up.
        if l + 1 < self.g.grids.len() {
            let (j, d) = (g.up_line[c as usize], g.up_coord[i as usize]);
            if j != NONE && d != NONE && from != Some((l + 1, j, d)) {
                let r = self.region[l + 1];
                if j >= r.0
                    && j < r.1
                    && d >= r.2
                    && d < r.3
                    && usable(&self.g.grids[l + 1], j)
                    && self.pair_ok(l, l, i, c)
                {
                    let up = &self.g.grids[l + 1];
                    let via = self.kit.via_scale(self.prices.via, l + 1);
                    let mut cost = via;
                    if !self.g.via_ok(node) {
                        cost += self.blocked_via();
                    }
                    cost += self.site(
                        l,
                        via,
                        marks.via_short[node],
                        marks.via_space[node],
                        self.extra.via(node),
                    ) + self.own_cut(l, node, v, back, via);
                    // A via where either line is no track pays the grid multiple of the row
                    // (`setGridCostU` of the grid graph).
                    if g.off_track[i as usize] || up.off_track[j as usize] {
                        cost += via * self.prices.off_track.saturating_sub(1);
                    }
                    if !self.in_guide(l + 1, j, d) {
                        cost += self.kit.via_scale(self.prices.off_guide_via, l + 1);
                    }
                    let h = self.h_at(l + 1, up.pos_line[j as usize], up.pos_coord[d as usize]);
                    f(self.node_at(l + 1, j, d), cost, h);
                }
            }
        }
        // A via down.
        if l > 0 {
            let (j, d) = (g.dn_line[c as usize], g.dn_coord[i as usize]);
            if j != NONE && d != NONE && from != Some((l - 1, j, d)) {
                let r = self.region[l - 1];
                if j >= r.0
                    && j < r.1
                    && d >= r.2
                    && d < r.3
                    && usable(&self.g.grids[l - 1], j)
                    && self.pair_ok(l - 1, l, i, c)
                {
                    let below = &self.g.grids[l - 1];
                    let site = below.node(j, d) as usize;
                    let via = self.kit.via_scale(self.prices.via, l);
                    let mut cost = via;
                    if !self.g.via_ok(site) {
                        cost += self.blocked_via();
                    }
                    cost += self.site(
                        l,
                        via,
                        marks.via_short[site],
                        marks.via_space[site],
                        self.extra.via(site),
                    ) + self.own_cut(l - 1, site, v, back, via);
                    if g.off_track[i as usize] || below.off_track[j as usize] {
                        cost += via * self.prices.off_track.saturating_sub(1);
                    }
                    if !self.in_guide(l - 1, j, d) {
                        cost += self.kit.via_scale(self.prices.off_guide_via, l);
                    }
                    let h = self.h_at(
                        l - 1,
                        below.pos_line[j as usize],
                        below.pos_coord[d as usize],
                    );
                    f(self.node_at(l - 1, j, d), cost, h);
                }
            }
        }
        // The access via down to the pin nodes at this node that the search aims at.
        if self.g.has_pin(node as u32) {
            for p in self.g.pins.at_node(node as u32) {
                let target = self.g.n_nodes as usize + p as usize;
                if self.target[target] != self.epoch || !self.access_ok(p as usize) {
                    continue;
                }
                f(
                    self.g.n_nodes + p,
                    self.pin_via(p as usize) + self.own_pin_cut(p as usize, v, back),
                    self.pin_h(p as usize),
                );
            }
        }
        // Wrong-way steps to the neighbouring kept line, at the coordinates that have them.
        if let Some(k0) = g.ww_at.get(c as usize).copied().filter(|&k| k != NONE) {
            let nww = g.ww.len();
            let wm = &marks.ww[l];
            // A step at the coordinate of a terminal is for the nets that have one there.
            let taken = g.ww_priv[k0 as usize] && g.ww_own.binary_search(&(k0, self.me)).is_err();
            let mut across = |j: u32, site: usize| {
                if taken
                    || !g.ww_has(site)
                    || !usable(g, j)
                    || from == Some((l, j, c))
                    || !self.step_ok(l, (i, c), (j, c))
                {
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
                let h = self.h_at(l, g.pos_line[j as usize], g.pos_coord[c as usize]);
                f(self.node_at(l, j, c), cost, h);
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

/// A terminal of a piece: the nodes where it is reached (one for a pin or a point of the clip
/// edge, several for the points of a pin or for joined points).
#[derive(Clone, Debug, Default)]
pub(super) struct Term {
    pub nodes: Vec<u32>,
    /// What stopping at a node costs.
    pub price: Vec<u32>,
    /// The pin (an index into the terminals of the net) when the nodes are its access points
    /// and the route ends at one of them; the other fields below are per node.
    pub pin: Option<u32>,
    /// The index of the point of each node: 0 is the preferred one.
    pub idx: Vec<u16>,
    /// The point of each node.
    pub pts: Vec<Terminal>,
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
        let mask = kit.masks.wire(kit.layers[l].lib, a, b);
        self.graph.mark_metal_of(kit, l, r, mask, me);
    }

    fn mark_pair_via(&mut self, l: usize, at: Point, me: u32) {
        let kit = self.kit;
        let p = kit.pairs[l];
        let pad = |l: usize| kit.masks.pad(kit.layers[l].lib, at);
        self.graph
            .mark_metal_of(kit, l, moved(p.bottom, at), pad(l), me);
        self.graph
            .mark_metal_of(kit, l + 1, moved(p.top, at), pad(l + 1), me);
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
    held: &super::held::Held,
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
            // Held metal (a hop of the antenna repair) is a fixed shape of its net: the repair
            // never rips it, so a net that meets it routes around it.
            let is_held = !held.is_empty()
                && held.of(n).is_some_and(|h| {
                    !poly.shapes.is_empty()
                        && poly.shapes.iter().all(|&s| {
                            let sh = &engine.shapes[s as usize];
                            h.shape(sh.layer, sh.rect)
                        })
                });
            if is_held && !class(Class::Special) {
                if member { pin_mark(n) } else { FIXED }
            } else if class(Class::Special) {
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
        // The maximal rectangles have no mask: the shapes with one ask what their mask asks.
        if kit.masks.reads(info.lib) {
            for (p, rect, mask) in engine.masked_shapes(info.lib, q) {
                let owner = mark(p);
                graph.mark_metal_of(kit, l, rect, mask, owner);
            }
        }
        if let Some(pair) = kit.pairs.get(l) {
            for (p, _, piece) in engine.maxrects(pair.cut_lib, q) {
                let owner = mark(p);
                graph.mark_cut(kit, l, piece.rect, owner);
            }
            for (p, cut, rules) in engine.adjacent_qualified(pair.cut_lib, q) {
                let owner = mark(p);
                graph.mark_adjacent(kit, pair.cut_lib, cut, &rules, owner);
            }
        }
    }
    // The cuts of a cut layer outside the range that has a `LAYER` spacing table with one of
    // the range.
    let mut across: Vec<usize> = kit
        .pairs
        .iter()
        .flat_map(|p| kit.tech.cut_partners(p.cut_lib.into()))
        .flatten()
        .filter(|&l| kit.pairs.iter().all(|p| usize::from(p.cut_lib) != l))
        .collect();
    across.sort_unstable();
    across.dedup();
    for lib in across.into_iter().filter_map(|l| u16::try_from(l).ok()) {
        for (p, _, piece) in engine.maxrects(lib, q) {
            let owner = mark(p);
            graph.mark_cut_across(kit, lib, piece.rect, owner);
        }
    }
    // The layers only the access vias of the pin nodes have: below the range and the cut
    // between.
    for (lib, cut) in graph.pins.loose_libs(kit) {
        for (p, _, piece) in engine.maxrects(lib, q) {
            let owner = mark(p);
            graph.mark_pins(kit, lib, piece.rect, owner, cut);
        }
        if kit.masks.reads(lib) {
            for (p, rect, mask) in engine.masked_shapes(lib, q) {
                let owner = mark(p);
                graph.mark_pins_of(kit, lib, rect, mask, owner, cut);
            }
        }
    }
}

/// Keeps the lines of an access point `at` of layer `l` in the window `rect`, as
/// `initTrackCoords_pin` does `[@tritonroute21]`: the point's own line across the wires of its
/// layer (the track or not), its coordinate along them as a line of the layer above, and its
/// coordinate on the layer below when it is a track there. The point is then a crossing, and a
/// wire runs on its own line with every mark and price of a track. This is the rule of kept metal
/// and of a pin on a layer of the range; a pin whose via starts below the range uses
/// [`force_pin_point`].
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

/// A point of a pin whose access via starts below the range (`below`) adds its own line and its
/// coordinate as a node of the layer it lands on, and no line on the layer above: only a point that
/// begins on a routing layer adds that line (`initTrackCoords_pin`).
pub(super) fn force_pin_point(
    kit: &Kit<'_>,
    uses: &mut [LayerUse],
    l: usize,
    at: Point,
    below: bool,
) {
    if !below {
        return force_point(kit, uses, l, at);
    }
    let (a, b) = if kit.layers[l].horizontal {
        (at.y, at.x)
    } else {
        (at.x, at.y)
    };
    uses[l].forced.push(a);
    uses[l].coords.push(b);
}

/// A wire of a route adds its own line and, at both ends, the line of the layer above (the layer
/// below at the top): `initTrackCoords_route`. The part of the wire inside `rect` counts, so a
/// wire that crosses the window adds its line at the window edges.
pub(super) fn force_route_wire(
    kit: &Kit<'_>,
    uses: &mut [LayerUse],
    layer: usize,
    a: Point,
    b: Point,
    rect: Rect,
) {
    let (lo, hi) = (
        Point {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
        },
        Point {
            x: a.x.max(b.x),
            y: a.y.max(b.y),
        },
    );
    if hi.x < rect.lo.x || lo.x > rect.hi.x || hi.y < rect.lo.y || lo.y > rect.hi.y {
        return;
    }
    let clip = |p: Point| Point {
        x: p.x.clamp(rect.lo.x, rect.hi.x),
        y: p.y.clamp(rect.lo.y, rect.hi.y),
    };
    force_point(kit, uses, layer, clip(a));
    force_point(kit, uses, layer, clip(b));
}

/// A via of a route adds the line of the preferred direction on both of its layers at its origin
/// (`initTrackCoords_route`). `bottom` and `top` are its layers in the range: a via that starts
/// below the range has no `bottom`.
pub(super) fn force_route_via(
    kit: &Kit<'_>,
    uses: &mut [LayerUse],
    bottom: Option<usize>,
    top: Option<usize>,
    at: Point,
) {
    if let Some(l) = bottom {
        force_point(kit, uses, l, at);
    } else if let Some(l) = top {
        force_pin_point(kit, uses, l, at, true);
    }
}

/// The route of one piece in this window.
#[derive(Clone, Debug, Default)]
pub(super) struct PieceRoute {
    pub wires: Vec<RoutedWire>,
    pub vias: Vec<RoutedVia>,
    /// Some search found no path.
    pub failed: bool,
    /// The searches.
    pub searches: u64,
    /// The points other than the preferred one the pins ended at: pin, point.
    pub picked: Vec<(u32, Terminal)>,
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
        self.work.watch(None);
        POOL.give(std::mem::take(&mut self.work));
    }
}

/// The working memory of the searches of a window.
pub(super) struct Search {
    work: SearchWork,
    target: Vec<u32>,
    /// Per node what stopping there costs, when the target epoch is current.
    price: Vec<u32>,
    guide: Vec<bool>,
    in_tree: Vec<u32>,
    /// Per via site the tree epoch at which it is too close to a cut of the net ([`OwnCuts`]);
    /// empty until a net needs it.
    near_cut: Vec<u32>,
    epoch: u32,
    region: Vec<(u32, u32, u32, u32)>,
    tree: Vec<u32>,
    path: Vec<u32>,
    nodes: usize,
    size: (usize, usize),
    /// What the searches of the window did.
    pub(super) ctr: Counters,
}

impl Search {
    /// Ends the searches of this window soon after `job` is cancelled (see
    /// [`SearchWork::watch`]).
    pub(super) fn watch(&mut self, job: &craft_kernel::Job) {
        self.work.watch(Some(job.clone()));
    }

    /// True when a cancel ended a search of this window: what the window holds is not a result.
    pub(super) fn aborted(&self) -> bool {
        self.work.aborted()
    }

    /// The bytes of the search records the work holds.
    pub(super) fn record_bytes(&self) -> u64 {
        self.work.record_bytes()
    }

    /// The bytes of the node tables and the guide flags.
    pub(super) fn table_bytes(&self) -> u64 {
        (self.target.capacity() * 4
            + self.price.capacity() * 4
            + self.in_tree.capacity() * 4
            + self.near_cut.capacity() * 4
            + self.guide.capacity()) as u64
    }

    /// The memory of a window of `nodes` nodes over `layers` layers and `size` `GCell`s.
    pub(super) fn new(nodes: usize, layers: usize, size: (usize, usize)) -> Search {
        Search {
            work: POOL.take(),
            target: vec![0; nodes],
            price: vec![0; nodes],
            guide: vec![false; layers * size.0 * size.1],
            in_tree: vec![0; nodes],
            near_cut: Vec::new(),
            epoch: 0,
            region: vec![(0, 0, 0, 0); layers],
            tree: Vec::new(),
            path: Vec::new(),
            nodes,
            size,
            ctr: Counters::default(),
        }
    }
}

/// Marks the shapes of a route.
pub(super) fn mark_route(router: &mut Router<'_>, r: &PieceRoute, me: u32) {
    for x in &r.wires {
        router.mark_wire(usize::from(x.layer), x.a, x.b, me);
    }
    // An access via of a pin on a layer of the range has its own pads, not those of the pair.
    let own_pads = router
        .input
        .net_index(me)
        .is_some_and(|k| !router.input.nets[k].via_only.is_empty());
    for x in &r.vias {
        let lib = router.input.vias[x.via as usize].bottom;
        let pair = router.kit.layers.iter().position(|i| i.lib == lib);
        if let Some(l) = pair.filter(|&l| !own_pads || x.via == router.kit.pairs[l].via) {
            router.mark_pair_via(l, x.at, me);
        } else {
            // An access via from below the range: its pads mark the pin nodes and the grid.
            let (kit, input) = (router.kit, router.input);
            router.graph.mark_access_via(kit, input, x.via, x.at, me);
        }
    }
}

/// Stamps in `near` with `epoch` the via sites of every pair whose cut is too close to the cut
/// `cut` of cut layer `cut_lib` of the same net: of the same cut layer, or of a layer with a
/// `LAYER` spacing table that asks something of one net.
fn stamp_own_cut(
    kit: &Kit<'_>,
    g: &WindowGraph,
    cut_lib: u16,
    cut: Rect,
    near: &mut [u32],
    epoch: u32,
) {
    let other = usize::from(cut_lib);
    for (l, p) in kit.pairs.iter().enumerate() {
        let lib = usize::from(p.cut_lib);
        let s = if lib == other {
            let s = kit.tech.own_cut_reach(lib);
            if s <= 0 {
                continue;
            }
            s
        } else {
            match kit.tech.cut_layers_reach(lib, other) {
                Some(s) if kit.tech.own_cut_layers_ruled(lib, other) => s,
                _ => continue,
            }
        };
        let x = (cut.lo.x - s - p.cut.hi.x, cut.hi.x + s - p.cut.lo.x);
        let y = (cut.lo.y - s - p.cut.hi.y, cut.hi.y + s - p.cut.lo.y);
        let horizontal = kit.layers[l].horizontal;
        let (across, along) = if horizontal { (y, x) } else { (x, y) };
        let grid = &g.grids[l];
        let span = |v: &[i32], (lo, hi): (i32, i32)| {
            v.partition_point(|&t| t < lo)..v.partition_point(|&t| t <= hi)
        };
        for i in span(&grid.lines, across) {
            for c in span(&grid.coords, along) {
                let at = crossing(horizontal, grid.lines[i], grid.coords[c]);
                if kit
                    .tech
                    .own_cuts_clash_on((lib, moved(p.cut, at)), (other, cut))
                {
                    near[grid.node(i as u32, c as u32) as usize] = epoch;
                }
            }
        }
    }
}

/// True when the pairs of `kit` have a rule between the cuts of one net: of one cut layer, or
/// of two through a `LAYER` spacing table.
fn own_cuts_ruled(kit: &Kit<'_>) -> bool {
    kit.pairs.iter().any(|p| {
        let lib = usize::from(p.cut_lib);
        kit.tech.own_cut_reach(lib) > 0
            || kit
                .tech
                .cut_partners(lib)
                .into_iter()
                .flatten()
                .any(|o| kit.tech.own_cut_layers_ruled(lib, o))
    })
}

/// Grows the tree of net `net` over its terminals `t` inside the box `bx`, with the guide
/// `cells` (layer, column, row; those outside the window `lo`, size of `s`, are left out), the
/// marker prices `extra` and the vias `has` the net has in the window besides this tree, and
/// marks it.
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
    has: &[RoutedVia],
    s: &mut Search,
) -> PieceRoute {
    let kit = router.kit;
    let me = router.input.nets[net as usize].id;
    let class = router.input.nets[net as usize].class;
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
        let ruled = own_cuts_ruled(kit);
        if ruled {
            s.near_cut.resize(s.nodes, 0);
            for v in has {
                let Some(cut_lib) = router.input.vias.get(v.via as usize).map(|x| x.cut) else {
                    continue;
                };
                if let Some(cut) = via_pad(router.input, v.via, cut_lib, v.at) {
                    stamp_own_cut(
                        kit,
                        &router.graph,
                        cut_lib,
                        cut,
                        &mut s.near_cut,
                        tree_epoch,
                    );
                }
            }
        }
        // The pins the search can come to: those near its box, whatever the fanout of the net.
        let all = &router.input.nets[net as usize].via_only;
        let only = if all.is_empty() {
            Vec::new()
        } else {
            let pitch = i32::try_from(kit.pitch).unwrap_or(0);
            near(all, grown(bx, kit.extent.max(pitch).saturating_mul(4)))
        };
        let mut kept: Vec<u32> = Vec::new();
        if !only.is_empty() {
            let grid = router.graph.n_nodes;
            let nodes = t.iter().flat_map(|x| &x.nodes).copied();
            kept.extend(nodes.filter(|&n| {
                if n >= grid {
                    return false;
                }
                let (l, at) = router.graph.point_of(kit, n);
                !wire_ok(kit, &only, usize::from(l), at, at)
            }));
        }
        let mut done = vec![false; t.len()];
        // The root: a terminal with one point if the piece has one. A terminal with several
        // nodes is a set of points joined already: all of them are the tree. A pin with several
        // access points is a set of start nodes: the root starts at all of them and keeps the one
        // its first path leaves from.
        let fixed = |x: &Term| x.pin.is_none();
        // A terminal of pin nodes is reached by a path that ends at one of them, never where one
        // passes; the root of pin nodes starts at all of them.
        let n_grid = router.graph.n_nodes;
        let pinned = |x: &Term| x.nodes.first().is_some_and(|&n| n >= n_grid);
        let root = t.iter().position(fixed).unwrap_or(0);
        s.tree.clear();
        done[root] = true;
        if fixed(&t[root]) && !pinned(&t[root]) {
            for &n in &t[root].nodes {
                if s.in_tree[n as usize] != tree_epoch {
                    s.tree.push(n);
                    s.in_tree[n as usize] = tree_epoch;
                }
            }
        }
        let mut last = t[root].nodes[0];
        let ring = ring_for(16 + router.kit.via_max(router.prices.via) + router.prices.short);
        loop {
            s.epoch += 1;
            let epoch = s.epoch;
            // Terminals the tree reached already.
            for (k, x) in t.iter().enumerate() {
                if done[k] {
                    continue;
                }
                // A pin with several points is reached where a path ends, never where one passes
                // (it is picked when the path is accepted).
                if x.pin.is_some() || pinned(x) {
                    continue;
                }
                if x.nodes.iter().any(|&n| s.in_tree[n as usize] == tree_epoch) {
                    done[k] = true;
                    for &m in &x.nodes {
                        if s.in_tree[m as usize] != tree_epoch {
                            s.in_tree[m as usize] = tree_epoch;
                            s.tree.push(m);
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
                for (&n, &c) in x.nodes.iter().zip(&x.price) {
                    s.target[n as usize] = epoch;
                    s.price[n as usize] = c;
                    let (ax, ay, al) = point_pos(router, n);
                    b.x = (b.x.0.min(ax), b.x.1.max(ax));
                    b.y = (b.y.0.min(ay), b.y.1.max(ay));
                    b.layers = (b.layers.0.min(al), b.layers.1.max(al));
                    // The track change is the bound of a grid node; a pin node is below the grid.
                    if n < n_grid {
                        let horizontal = kit.layers[al as usize].horizontal;
                        cands.push((if horizontal { ay } else { ax }, u64::from(c)));
                    }
                    nodes.push(n);
                }
                // The track change of a terminal bounds the stops at it only.
                if b.layers.0 == b.layers.1 && b.layers.0 >= 0 && cands.len() == nodes.len() {
                    let l = b.layers.0 as usize;
                    b.line_layer = Some(l);
                    b.lines = cands.iter().map(|x| x.0).collect();
                    b.lines.sort_unstable();
                    b.lines.dedup();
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
            // later one): the least price of a terminal is over what the search reads.
            for ((_, b), nodes) in aims.iter_mut().zip(&aim_nodes) {
                b.min_price = nodes
                    .iter()
                    .map(|&n| u64::from(s.price[n as usize]))
                    .min()
                    .unwrap_or(0);
            }
            let (aim_box, more_aims) = combine_aims(aims);
            let view = NetView {
                kit,
                input: router.input,
                only: &only,
                kept: &kept,
                g: &router.graph,
                me,
                prices: router.prices,
                aim: aim_box,
                more: more_aims,
                region: &s.region,
                guide: &s.guide,
                target: &s.target,
                epoch,
                price: &s.price,
                extra,
                own: OwnCuts {
                    ruled,
                    near: &s.near_cut,
                    epoch: tree_epoch,
                },
                nodes: s.nodes,
                ring,
            };
            // Start nodes: the tree near the aim, at no cost, or any track of a free root.
            // The choice of the start nodes is on the plain distance.
            let h_of = |n: u32| view.plain(n);
            let free_root = s.tree.is_empty();
            let starts: &[u32] = if free_root { &t[root].nodes } else { &s.tree };
            // Every point of the root pin starts the search, as in the reference; the nodes of
            // the tree start it near the aim only.
            let hmin = starts.iter().map(|&n| h_of(n)).min().unwrap_or(0);
            let reach = if free_root {
                u64::MAX / 2
            } else {
                SOURCE_SLACK * 16
            };
            let sources: Vec<(u32, u64)> = starts
                .iter()
                .enumerate()
                .filter(|&(_, &n)| h_of(n) <= hmin + reach)
                .map(|(k, &n)| {
                    let c = if free_root {
                        u64::from(t[root].price[k])
                    } else {
                        0
                    };
                    (n, c)
                })
                .collect();
            out.searches += 1;
            let (pops0, pushes0) = (s.work.pops, s.work.pushes);
            let t0 = super::counters::lap();
            let found = s.work.run(&view, sources);
            s.ctr.search_ns += super::counters::ns_since(t0);
            let boxed: u64 = (0..view.g.grids.len())
                .map(|l| {
                    let (i0, i1, c0, c1) = view.region[l];
                    u64::from(i1.saturating_sub(i0)) * u64::from(c1.saturating_sub(c0))
                })
                .sum();
            s.ctr.search(
                s.work.pops - pops0,
                s.work.pushes - pushes0,
                boxed,
                s.nodes as u64,
                multi,
                class,
            );
            let Some(found) = found else {
                out.failed = true;
                break;
            };
            // The path back to the tree.
            s.path.clear();
            let mut v = found.node;
            loop {
                s.path.push(v);
                match s.work.parent(v) {
                    Some(q) => v = q,
                    None => break,
                }
            }
            let reached = found.node;
            if s.tree.is_empty()
                && let (Some(pin), Some(&n)) = (t[root].pin, s.path.last())
                && let Some(q) = t[root].nodes.iter().position(|&m| m == n)
            {
                pick(&mut out, pin, &t[root], q);
            }
            // The access vias of the pin nodes the path starts or ends at are metal of the net.
            let from_pin = s
                .tree
                .is_empty()
                .then(|| s.path.last().copied())
                .flatten()
                .filter(|&n| n >= n_grid);
            for n in [from_pin, (reached >= n_grid).then_some(reached)]
                .into_iter()
                .flatten()
            {
                router.graph.mark_pin_via(kit, n - n_grid, me);
                if ruled && let Some(cut) = router.graph.pins.nodes[(n - n_grid) as usize].cut {
                    stamp_own_cut(
                        kit,
                        &router.graph,
                        cut.lib,
                        cut.rect,
                        &mut s.near_cut,
                        tree_epoch,
                    );
                }
            }
            for k in 0..s.path.len() {
                let n = s.path[k];
                if n >= n_grid {
                    continue;
                }
                if s.in_tree[n as usize] != tree_epoch {
                    s.in_tree[n as usize] = tree_epoch;
                    s.tree.push(n);
                }
            }
            last = reached;
            // A pin whose point the path ends at is reached there, and takes that point: there
            // is a via at the point it ends at only, never at one a path passes.
            for (k, x) in t.iter().enumerate() {
                if done[k] {
                    continue;
                }
                if let Some(q) = x.nodes.iter().position(|&m| m == reached) {
                    done[k] = true;
                    if let Some(pin) = x.pin {
                        pick(&mut out, pin, x, q);
                    }
                }
            }
            // The steps into wires and vias.
            let pts: Vec<(u8, Point)> = s
                .path
                .iter()
                .filter(|&&n| n < n_grid)
                .map(|&n| router.graph.point_of(kit, n))
                .collect();
            let (new_wires, new_vias) = segments(kit, &pts);
            if ruled {
                for (a, b) in pts
                    .iter()
                    .zip(pts.iter().skip(1))
                    .filter(|(a, b)| a.0 != b.0)
                {
                    let l = usize::from(a.0.min(b.0));
                    let cut = moved(kit.pairs[l].cut, b.1);
                    let cut_lib = kit.pairs[l].cut_lib;
                    stamp_own_cut(
                        kit,
                        &router.graph,
                        cut_lib,
                        cut,
                        &mut s.near_cut,
                        tree_epoch,
                    );
                }
            }
            let part = PieceRoute {
                wires: new_wires,
                vias: new_vias,
                ..PieceRoute::default()
            };
            mark_route(router, &part, me);
            out.wires.extend(part.wires);
            out.vias.extend(part.vias);
        }
    }
    for &(l, x, y) in cells {
        if inside(x, y) {
            s.guide[cell(l, x, y)] = false;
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

/// Records that the route of pin `pin` ended at node `q` of its terminal `x`: a point other than
/// the preferred one is reported.
fn pick(out: &mut PieceRoute, pin: u32, x: &Term, q: usize) {
    if x.idx[q] != 0 {
        out.picked.push((pin, x.pts[q]));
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
    if n >= r.graph.n_nodes {
        let pin = &r.graph.pins.nodes[(n - r.graph.n_nodes) as usize];
        return (
            r.kit.pos(pin.at.x),
            r.kit.pos(pin.at.y),
            i64::from(pin.layer) - 1,
        );
    }
    let (l, at) = r.graph.point_of(r.kit, n);
    (r.kit.pos(at.x), r.kit.pos(at.y), i64::from(l))
}

/// Lengthens the metal of a piece past its cuts where the line end enclosure rules ask for it
/// ([`sc_drc::Tech::line_end_metal`]): per layer with such a rule and per via of the piece on
/// it, the access vias of its pins included, a wire along the layer from the via to the new end. The wires, via pads and pin metal
/// that hold the cut across the layer count as the metal it has already. The ends stay inside
/// the window. Without a rule it does nothing. Returns the wires added.
#[allow(
    clippy::too_many_lines,
    reason = "one via at a time, its metal and its wire"
)]
pub(super) fn fix_line_ends(
    router: &mut Router<'_>,
    net: &super::DetailedNet,
    pins: &[u32],
    picked: &[(u32, Terminal)],
    wires: &mut Vec<RoutedWire>,
    vias: &[RoutedVia],
) -> u64 {
    let kit = router.kit;
    if !kit.tech.has_line_end_enclosure() {
        return 0;
    }
    let input = router.input;
    let mut vias = vias.to_vec();
    // The access vias of the pins of the piece are its metal too.
    vias.extend(pins.iter().filter_map(|&pin| {
        let t = picked
            .iter()
            .find(|x| x.0 == pin)
            .map_or(&net.terminals[pin as usize], |x| &x.1);
        t.via.map(|via| RoutedVia { via, at: t.at })
    }));
    vias.sort_unstable();
    vias.dedup();
    // The cuts of the piece: (the via, the cut layer, the rectangle).
    let cuts: Vec<(RoutedVia, u16, Rect)> = vias
        .iter()
        .flat_map(|&v| {
            let via = &input.vias[v.via as usize];
            via.pieces
                .iter()
                .filter(|p| p.layer == via.cut)
                .map(move |p| (v, via.cut, moved(p.rect, v.at)))
        })
        .collect();
    let mut count = 0u64;
    for (l, info) in kit.layers.iter().enumerate() {
        let lib = usize::from(info.lib);
        if kit.tech.layers[lib].eol_enclosure.is_empty() {
            continue;
        }
        let along = sc_drc::rules::Axis::along(info.horizontal);
        // A rectangle as (low, high) along the layer and (low, high) across it.
        let turn = |r: Rect| {
            if info.horizontal {
                ((r.lo.x, r.hi.x), (r.lo.y, r.hi.y))
            } else {
                ((r.lo.y, r.hi.y), (r.lo.x, r.hi.x))
            }
        };
        let rect_of = |a: (i32, i32), c: (i32, i32)| {
            let (lo, hi) = if info.horizontal {
                ((a.0, c.0), (a.1, c.1))
            } else {
                ((c.0, a.0), (c.1, a.1))
            };
            Rect {
                lo: Point { x: lo.0, y: lo.1 },
                hi: Point { x: hi.0, y: hi.1 },
            }
        };
        for &(v, cut_lib, cut) in &cuts {
            let Some(pad) = via_pad(input, v.via, info.lib, v.at) else {
                continue;
            };
            let metal = wires
                .iter()
                .filter(|w| usize::from(w.layer) == l)
                .map(|w| router.layer_rect(l, w.a, w.b))
                .chain(
                    vias.iter()
                        .filter_map(|o| via_pad(input, o.via, info.lib, o.at)),
                )
                .chain(
                    net.pin_metal
                        .iter()
                        .filter(|p| usize::from(p.0) == l)
                        .map(|p| p.1),
                );
            let (a, c) = turn(pad);
            let a = stretch(a, turn(cut).1, metal.map(turn));
            let near = |w: i32| {
                let d = i64::from(w) * i64::from(w);
                cuts.iter().any(|&(_, k, other)| {
                    let dx = gap_of(cut.lo.x, cut.hi.x, other.lo.x, other.hi.x);
                    let dy = gap_of(cut.lo.y, cut.hi.y, other.lo.y, other.hi.y);
                    (k, other) != (cut_lib, cut) && dx * dx + dy * dy < d
                })
            };
            let have = rect_of(a, c);
            let need = kit.tech.line_end_metal_of(
                (lib, kit.masks.pad(info.lib, v.at)),
                usize::from(cut_lib),
                cut,
                have,
                along,
                &near,
            );
            let n = turn(need).0;
            if need == have {
                continue;
            }
            let Some(wire) = wire_past(kit, l, v.at, a, n, turn(router.rect).0) else {
                continue;
            };
            if wires.contains(&wire) || !patch_ok(kit, input, &net.via_only, &wire, &vias) {
                continue;
            }
            wires.push(wire);
            router.mark_wire(l, wire.a, wire.b, net.id);
            count += 1;
        }
    }
    count
}

/// The wire on layer `l` from the via at `at` that takes the metal along the layer from `have`
/// to `need`, kept inside `window` (all three along the layer); `None` when it has no length.
pub(super) fn wire_past(
    kit: &Kit<'_>,
    l: usize,
    at: Point,
    have: (i32, i32),
    need: (i32, i32),
    window: (i32, i32),
) -> Option<RoutedWire> {
    let info = &kit.layers[l];
    let hw = info.width / 2;
    let (a, across) = if info.horizontal {
        (at.x, at.y)
    } else {
        (at.y, at.x)
    };
    let from = if need.0 < have.0 {
        (need.0 + hw).max(window.0.min(a)).min(a)
    } else {
        a
    };
    let to = if need.1 > have.1 {
        (need.1 - hw).min(window.1.max(a)).max(a)
    } else {
        a
    };
    let pt = |x: i32| {
        if info.horizontal {
            Point { x, y: across }
        } else {
            Point { x: across, y: x }
        }
    };
    (from != to).then(|| RoutedWire {
        layer: l as u8,
        a: pt(from),
        b: pt(to),
    })
}

/// The stretch along a layer of the metal about `from`: `from` joined with every rectangle of
/// `metal` (along, across) that covers `across` and meets the stretch.
fn stretch(
    from: (i32, i32),
    across: (i32, i32),
    metal: impl Iterator<Item = ((i32, i32), (i32, i32))>,
) -> (i32, i32) {
    let mut held: Vec<(i32, i32)> = metal
        .filter(|(_, x)| x.0 <= across.0 && x.1 >= across.1)
        .map(|r| r.0)
        .collect();
    held.sort_unstable();
    let mut a = from;
    loop {
        let before = a;
        for &x in &held {
            if x.0 <= a.1 && x.1 >= a.0 {
                a = (a.0.min(x.0), a.1.max(x.1));
            }
        }
        if a == before {
            return a;
        }
    }
}

/// The gap of two intervals, 0 when they meet.
fn gap_of(a0: i32, a1: i32, b0: i32, b1: i32) -> i64 {
    (i64::from(a0.max(b0)) - i64::from(a1.min(b1))).max(0)
}

/// Settles the minimum area of what a piece has: per layer the touching rectangles of its wires,
/// via pads and the pin metal of the net form polygons, and one below the rule grows at a wire
/// end, or a via pad grows a wire, on the side with room. A polygon that holds a point of
/// `fixed_points` (a crossing, a cut at the window edge) is not touched: its metal goes on beyond
/// the window. The pin metal of the net on the layer (cell pins, macro pins and I/O pins alike)
/// joins the polygons it touches and counts in their area, as the shapes of a net do in the
/// reference checker; a polygon of pin metal alone is not touched. Returns the ends extended.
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
        // Access vias land their pad here too; the pin shape joins below, on every layer.
        for &pin in pins {
            let tm = picked
                .iter()
                .find(|x| x.0 == pin)
                .map_or(&net.terminals[pin as usize], |x| &x.1);
            if usize::from(tm.layer) == l
                && let Some(v) = tm.via
                && let Some(r) = via_pad(router.input, v, info.lib, tm.at)
            {
                rects.push((r, None));
            }
        }
        // The crossings and cuts of the window edge: their metal goes on beyond the window.
        let fixed: Vec<Point> = fixed_points
            .iter()
            .filter(|p| usize::from(p.0) == l)
            .map(|p| p.1)
            .collect();
        if rects.is_empty() {
            continue;
        }
        // The pin metal of the net on this layer joins the polygon it touches and counts in its
        // area, for macro and I/O pins as for cell pins; a polygon of pin metal alone is not
        // touched. The rectangles from `own` on are pin metal.
        let own = rects.len();
        for &(pl, r) in &net.pin_metal {
            if usize::from(pl) == l {
                rects.push((r, None));
            }
        }
        // Touching rectangles form a polygon.
        for members in polygons_of(&rects) {
            if members.iter().all(|&m| m >= own) {
                continue;
            }
            if fixed.iter().any(|&at| {
                let at = Rect { lo: at, hi: at };
                members.iter().any(|&m| touches(rects[m].0, at))
            }) {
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
                let Some(&pad) = members.iter().find(|&&m| m < own && rects[m].1.is_none()) else {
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
            // The wire runs from where the metal of the polygon on its track ends, so that what
            // it adds beyond is new metal. The box of the polygon is not that end: a pin may
            // reach far beside the track.
            let hw = info.width / 2;
            let (seed_lo, seed_hi) = (lo, hi);
            let strip = |r: Rect| {
                let (along, side) = if info.horizontal {
                    ((r.lo.x, r.hi.x), (r.lo.y, r.hi.y))
                } else {
                    ((r.lo.y, r.hi.y), (r.lo.x, r.hi.x))
                };
                (side.0 < across + hw && side.1 > across - hw).then_some(along)
            };
            let (mut run_lo, mut run_hi) = (lo - hw, hi + hw);
            loop {
                let mut wider = false;
                for (a, b) in members.iter().filter_map(|&m| strip(rects[m].0)) {
                    // Metal within the length of the patch beyond an end counts to the run.
                    if a <= run_hi + more && b >= run_lo - more && (a < run_lo || b > run_hi) {
                        (run_lo, run_hi) = (run_lo.min(a), run_hi.max(b));
                        wider = true;
                    }
                }
                if !wider {
                    break;
                }
            }
            let (lo, hi) = (lo.min(run_lo + hw), hi.max(run_hi - hw));
            let (win_lo, win_hi) = if info.horizontal {
                (router.rect.lo.x, router.rect.hi.x)
            } else {
                (router.rect.lo.y, router.rect.hi.y)
            };
            let room =
                |r: &Router<'_>, from: i32, to: i32| side_free(r, l, across, from, to, net.id);
            let (up_fits, dn_fits) = (hi + more <= win_hi, lo - more >= win_lo);
            // All the wire adds on a side is looked at, the part over the metal of the polygon
            // and over its gaps too.
            let up_ok = up_fits && room(router, seed_hi, hi + more);
            let dn_ok = dn_fits && room(router, lo - more, seed_lo);
            // A side with no metal of another owner is taken; when both have some, the patch
            // goes to the side whose box costs less (`routeNet_postAstarAddPatchMetal` takes
            // the cheaper of the two boxes by their shape costs; ties go up).
            let up_first = if up_ok || dn_ok || !(up_fits && dn_fits) {
                up_ok || !dn_ok && up_fits
            } else {
                side_cost(router, l, across, seed_hi, hi + more, net.id)
                    <= side_cost(router, l, across, lo - more, seed_lo, net.id)
            };
            // The other end stays where it is: all that the wire adds is what was looked at.
            let (new_lo, new_hi) = if up_first && up_fits {
                (seed_lo, hi + more)
            } else if dn_fits {
                (lo - more, seed_hi)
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
            // A patch that would newly touch a pin reached by a via inside it only is left out.
            let patch = RoutedWire {
                layer: l as u8,
                a: pt(new_lo),
                b: pt(new_hi),
            };
            let had = wire.is_some_and(|k| !wire_ok(kit, &net.via_only, l, wires[k].a, wires[k].b));
            if !had && !patch_ok(kit, router.input, &net.via_only, &patch, vias) {
                continue;
            }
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

/// The polygons of `rects`: the members of each group of touching rectangles, ascending, the
/// groups in the order of their least member. One pass over the rectangles after the sweep, so
/// the cost does not grow with the number of polygons.
fn polygons_of(rects: &[(Rect, Option<usize>)]) -> Vec<Vec<usize>> {
    let n = rects.len();
    let mut parent: Dsu<usize> = Dsu::new(n);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_unstable_by_key(|&i| (rects[i].0.lo.x, i));
    for (s, &i) in order.iter().enumerate() {
        for &j in &order[s + 1..] {
            if rects[j].0.lo.x > rects[i].0.hi.x {
                break;
            }
            if touches(rects[i].0, rects[j].0) {
                parent.union(i, j);
            }
        }
    }
    group_by_root(n, |i| parent.find(i))
}

/// The members `0..n` grouped by `root_of`, ascending, the groups in the order of their first
/// member (the root of a `Dsu` is its least member). `root_of` is asked once per member.
fn group_by_root(n: usize, mut root_of: impl FnMut(usize) -> usize) -> Vec<Vec<usize>> {
    let mut group_of: Vec<usize> = vec![usize::MAX; n];
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        let root = root_of(i);
        if group_of[root] == usize::MAX {
            group_of[root] = groups.len();
            groups.push(Vec::new());
        }
        groups[group_of[root]].push(i);
    }
    groups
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

/// What a patch along the track at `across` on `from..to` costs: the length of each step with
/// metal of another owner, times the multiple of the row for it (`hasRouteShapeCostAdj` and
/// `hasFixedShapeCostAdj` of the reference, at least 1 where a row has none).
fn side_cost(r: &Router<'_>, l: usize, across: i32, from: i32, to: i32, me: u32) -> u64 {
    let g = &r.graph.grids[l];
    let Ok(i) = g.lines.binary_search(&across) else {
        return u64::MAX;
    };
    let nc = g.coords.len();
    if nc < 2 {
        return u64::MAX;
    }
    let c0 = g.coords.partition_point(|&v| v <= from).saturating_sub(1);
    let c1 = g.coords.partition_point(|&v| v < to).min(nc - 1);
    let row = g.base as usize + i * nc;
    (c0..c1)
        .map(|c| {
            let m = r.graph.marks.wire_space[row + c];
            if m == EMPTY || is_own(m, me) {
                return 0;
            }
            let len = u64::from((g.coords[c + 1] - g.coords[c]).unsigned_abs());
            let weight = if is_fixed(m) || is_block(m) {
                r.prices.fixed_mult
            } else {
                r.prices.drc
            };
            len * weight.max(1)
        })
        .sum()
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
    fn a_conflict_with_a_shape_that_blocks_every_net_costs_the_fixed_factor_and_one_with_a_net_once()
     {
        use super::{
            super::graph::{FIXED, HELD, MANY},
            FIXED_ONE, fixed_cost,
        };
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

    use craft_core::geom::{Point, Rect};
    use craft_db::library::{EolEndToEnd, EolSpacing, Layer, LayerKind, LayerRules};
    use sc_drc::Tech;

    use super::super::graph::{EMPTY, LayerInfo, LayerUse, PairVia, WindowGraph};
    use super::{
        Extra, Kit, NetView, Pool, Prices, Release, RoutedWire, SearchGraph, SearchWork, segments,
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
            extent: 0,
            masks: &crate::masks::NO_MASKS,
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
            extent: 0,
            masks: &crate::masks::NO_MASKS,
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
            extent: 0,
            masks: &crate::masks::NO_MASKS,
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
            masks: None,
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
                Some(craft_db::library::Direction::Horizontal),
            ),
            l("v1", LayerKind::Cut, None),
            l(
                "m2",
                LayerKind::Routing,
                Some(craft_db::library::Direction::Vertical),
            ),
        ];
        let mut rules = vec![LayerRules::default(); 3];
        for k in [0, 2] {
            let r = &mut rules[k];
            if spacing {
                r.spacing.push(craft_db::library::Spacing {
                    min: 100,
                    rule: craft_db::library::SpacingRule::Plain,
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
            let c = craft_db::library::CutClassRef {
                class: 0,
                edge: None,
            };
            rules[1].cut_classes = vec![craft_db::library::CutClass {
                name: "c".to_owned(),
                width: 60,
                length: None,
                cuts: None,
            }];
            rules[1]
                .cut_spacing_tables
                .push(craft_db::library::CutSpacingTable {
                    same_mask: false,
                    default: Some(default),
                    same: None,
                    layer: None,
                    center_to_center: Vec::new(),
                    center_and_edge: None,
                    prl: None,
                    cols: vec![c],
                    rows: vec![c],
                    entries: vec![craft_db::library::CutTableEntry {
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
    }

    const SPACE: u64 = 64;
    /// The owner of the metal the marks stand for, and of the net searching.
    const OTHER: u32 = 5;
    const ME: u32 = 1;

    impl Fix {
        fn new() -> Fix {
            Fix {
                tech: end_tech(),
                xs: vec![0, 2000],
            }
        }

        /// A fix with a spacing of 100 for the pads inside a path.
        fn spaced() -> Fix {
            Fix {
                tech: tech_with(true),
                ..Fix::new()
            }
        }

        fn kit(&self) -> Kit<'_> {
            let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
            let info = |lib, horizontal| LayerInfo {
                lib,
                horizontal,
                width: 100,
                tracks: tracks.clone(),
                layer_pitch: 200,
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
                extent: 0,
                masks: &crate::masks::NO_MASKS,
            }
        }
    }

    fn graph(kit: &Kit<'_>) -> WindowGraph {
        let uses: Vec<LayerUse> = (0..kit.layers.len())
            .map(|_| LayerUse {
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

    thread_local! {
        /// Set: no node of the views is inside the guide, and a via off the guide costs this.
        static OFF_GUIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    }

    /// A pin node under the second layer leaves the first one: no via lies between it and a
    /// node of the first layer, and one lies under a pin node that lands on the first.
    #[test]
    fn the_bound_of_a_pin_node_counts_the_vias_from_the_layer_it_leaves() {
        let fix = Fix::new();
        let kit = fix.kit();
        let mut g = graph(&kit);
        let at = Point { x: 900, y: 500 };
        let high = g.push_test_pin(&kit, ME, 1, at);
        let low = g.push_test_pin(&kit, ME, 0, at);
        let target = node(&g, &kit, 0, at.x, at.y);
        let (a, b) = (g.n_nodes + high, g.n_nodes + low);
        with_view(&kit, &g, target, |view| {
            assert_eq!(view.heuristic(a), 0);
            assert!(view.heuristic(b) > 0);
        });
    }

    /// The access via of a pin on a layer of the range has pads of its own: its route marks
    /// those, not the pads of the via the search draws between the two layers.
    #[test]
    fn a_route_marks_the_pads_of_an_access_via_of_a_pin_on_a_layer_of_the_range() {
        use super::super::{DetailedInput, DetailedNet, ViaOnlyPin};
        use super::{PieceRoute, RoutedVia, Router, mark_route};
        use crate::access::{AccessVia, Piece};

        let fix = Fix::new();
        let kit = fix.kit();
        let via = |half: i32| AccessVia {
            name: format!("v{half}"),
            default: false,
            generated: false,
            bottom: 0,
            cut: 1,
            top: 2,
            pieces: [(0, half), (1, 30), (2, 50)]
                .map(|(layer, h)| Piece {
                    layer,
                    rect: rect(-h, -50, h, 50),
                })
                .to_vec(),
        };
        let input = DetailedInput {
            vias: vec![via(50), via(450)],
            nets: vec![DetailedNet {
                id: ME,
                via_only: vec![ViaOnlyPin {
                    layer: 0,
                    shapes: vec![(0, rect(800, 450, 1000, 550))],
                    pads: Vec::new(),
                }],
                ..DetailedNet::default()
            }],
            ..DetailedInput::default()
        };
        let graph = graph(&kit);
        let far = node(&graph, &kit, 0, 1300, 500) as usize;
        let mut router = Router {
            kit: &kit,
            input: &input,
            graph,
            prices: Prices {
                via: 4,
                short: 64,
                fixed: super::FIXED_ONE,
                space: 16,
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
        assert_eq!(router.graph.marks.wire_short[far], super::EMPTY);
        let route = PieceRoute {
            vias: vec![RoutedVia {
                via: 1,
                at: Point { x: 900, y: 500 },
            }],
            ..PieceRoute::default()
        };
        mark_route(&mut router, &route, ME);
        assert_eq!(router.graph.marks.wire_short[far], ME);
    }

    /// Kept metal (a patch past a clip edge) ends on the east end of a pin that only a via may
    /// reach. The search takes the step or the via at that node, and keeps every other wire off
    /// the pin: the straight wire from the west would run through it.
    #[test]
    fn kept_metal_on_a_via_only_pin_opens_that_node_and_not_the_rest_of_the_pin() {
        use super::super::{DetailedInput, DetailedNet, ViaOnlyPin};
        use super::{Router, Search, Term, grow_tree, touches};
        use crate::access::{AccessVia, Piece};

        let fix = Fix::new();
        let kit = fix.kit();
        let pin = rect(700, 450, 1300, 550);
        let piece = |layer, h: i32| Piece {
            layer,
            rect: rect(-h, -h, h, h),
        };
        let input = DetailedInput {
            vias: vec![AccessVia {
                name: "v1".to_owned(),
                default: true,
                generated: false,
                bottom: 0,
                cut: 1,
                top: 2,
                pieces: vec![piece(0, 50), piece(1, 30), piece(2, 50)],
            }],
            nets: vec![DetailedNet {
                id: ME,
                via_only: vec![ViaOnlyPin {
                    layer: 0,
                    shapes: vec![(0, pin)],
                    pads: Vec::new(),
                }],
                ..DetailedNet::default()
            }],
            ..DetailedInput::default()
        };
        let mut g = graph(&kit);
        let kept = Point { x: 1300, y: 500 };
        let nodes = [Point { x: 100, y: 500 }, kept].map(|p| g.terminal(&kit, 0, p, ME).unwrap());
        g.finish(&kit);
        let (total, all) = (g.total_nodes(), rect(0, 0, 2000, 2000));
        let mut router = Router {
            kit: &kit,
            input: &input,
            graph: g,
            prices: Prices {
                via: 4,
                short: 64,
                fixed: super::FIXED_ONE,
                space: 16,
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
            rect: all,
        };
        let terms = nodes.map(|n| Term {
            nodes: vec![n],
            price: vec![0],
            ..Term::default()
        });
        let mut search = Search::new(total, kit.layers.len(), (1, 1));
        let route = grow_tree(
            &mut router,
            (0, 0),
            0,
            &[(0, 0, 0), (1, 0, 0)],
            all,
            &terms,
            &Extra::default(),
            &[],
            &mut search,
        );
        assert!(
            !route.failed,
            "no step and no via was taken at the kept node"
        );
        for w in route.wires.iter().filter(|w| w.layer == 0) {
            let metal = rect(
                w.a.x.min(w.b.x) - 50,
                w.a.y.min(w.b.y) - 50,
                w.a.x.max(w.b.x) + 50,
                w.a.y.max(w.b.y) + 50,
            );
            let one_step_at_kept = (w.a == kept || w.b == kept)
                && (w.a.x - w.b.x).abs() + (w.a.y - w.b.y).abs() <= 200;
            assert!(
                !touches(metal, pin) || one_step_at_kept,
                "{w:?} in {:?}",
                route.wires
            );
        }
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
        with_view_full(kit, g, target, extra, (0, None), f)
    }

    /// [`with_view_extra`] with the stop price `price` at the target and, with `tracks`, the
    /// track change and the stop price in the heuristic.
    fn with_view_full<T>(
        kit: &Kit<'_>,
        g: &WindowGraph,
        target: u32,
        extra: &Extra,
        (stop, tracks): (u32, Option<u64>),
        f: impl FnOnce(&NetView<'_>) -> T,
    ) -> T {
        with_view_multi(kit, g, &[(target, stop)], extra, tracks, f)
    }

    /// [`with_view_full`] with several terminals, each a node (a pin node of the graph too) and
    /// its stop price; the first is the nearest.
    fn with_view_multi<T>(
        kit: &Kit<'_>,
        g: &WindowGraph,
        terms: &[(u32, u32)],
        extra: &Extra,
        tracks: Option<u64>,
        f: impl FnOnce(&NetView<'_>) -> T,
    ) -> T {
        let costs = COSTS.with(std::cell::Cell::get);
        let off_guide = OFF_GUIDE.with(std::cell::Cell::get);
        let grid = GRID_PRICES.with(std::cell::Cell::get);
        let (across, off_track) = grid.map_or((3, 4), |g| (g.0, g.1));
        let nodes = g.total_nodes();
        let mut price = vec![0u32; nodes];
        let mut targets = vec![0u32; nodes];
        for &(n, p) in terms {
            price[n as usize] = p;
            targets[n as usize] = 1;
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
                if n >= g.n_nodes {
                    let pin = &g.pins.nodes[(n - g.n_nodes) as usize];
                    let mut a = super::Aim::point(
                        kit.pos(pin.at.x),
                        kit.pos(pin.at.y),
                        i64::from(pin.layer) - 1,
                    );
                    a.min_price = if tracks.is_some() { u64::from(stop) } else { 0 };
                    return (k as u64, a);
                }
                let l = g.layer_of(n);
                let (_, at) = g.point_of(kit, n);
                let (x, y) = (kit.pos(at.x), kit.pos(at.y));
                let mut a = super::Aim::point(x, y, l as i64);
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
        let input = super::DetailedInput::default();
        let view = NetView {
            kit,
            input: &input,
            only: &[],
            kept: &[],
            g,
            me: ME,
            prices: Prices {
                via: grid.map_or(tracks.unwrap_or(16), |g| g.2),
                short: 64,
                fixed: super::FIXED_ONE,
                space: SPACE,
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
            guide: &vec![off_guide.is_none(); g.grids.len()],
            target: &targets,
            epoch: 1,
            price: &price,
            extra,
            own: super::OwnCuts {
                ruled: super::own_cuts_ruled(kit),
                ..super::OwnCuts::default()
            },
            nodes: g.total_nodes(),
            ring: 64,
        };
        f(&view)
    }

    /// `m1`, `v1`, `m2`, `v2`, `m3`, with a `SAMENET` table of 200 between `v2` and `v1`.
    fn tech_cut_layers() -> Tech {
        use craft_db::library::{
            CutClassRef, CutSameKind, CutSpacingTable, CutTableEntry, CutTableLayer, Direction,
        };
        let l = |name: &str, kind, direction| Layer {
            masks: None,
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
            l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
            l("v1", LayerKind::Cut, None),
            l("m2", LayerKind::Routing, Some(Direction::Vertical)),
            l("v2", LayerKind::Cut, None),
            l("m3", LayerKind::Routing, Some(Direction::Horizontal)),
        ];
        let all = CutClassRef {
            class: CutClassRef::ALL,
            edge: None,
        };
        let mut rules = vec![LayerRules::default(); 5];
        rules[3].cut_spacing_tables.push(CutSpacingTable {
            default: None,
            same: Some(CutSameKind::Net),
            same_mask: false,
            layer: Some(CutTableLayer {
                layer: craft_core::id::LayerId::new(1),
                no_stack: false,
                non_zero_enclosure: false,
                except_enclosure: None,
            }),
            center_to_center: Vec::new(),
            center_and_edge: None,
            prl: None,
            cols: vec![all],
            rows: vec![all],
            entries: vec![CutTableEntry {
                spacing1: Some(200),
                spacing2: Some(200),
            }],
        });
        Tech::new(&layers, &rules, 1000, 1).0
    }

    /// [`Fix::kit`] with `m3` and the via of `v2` above it.
    fn kit_cut_layers(fix: &Fix) -> Kit<'_> {
        let mut kit = fix.kit();
        let (mut m3, mut v2) = (kit.layers[0].clone(), kit.pairs[0]);
        m3.lib = 4;
        (v2.via, v2.cut_lib) = (1, 3);
        kit.layers.push(m3);
        kit.pairs.push(v2);
        kit
    }

    #[test]
    fn a_cut_of_the_net_stamps_the_via_sites_of_the_other_cut_layer_too_close_to_it() {
        let fix = Fix {
            tech: tech_cut_layers(),
            ..Fix::new()
        };
        let kit = kit_cut_layers(&fix);
        let g = graph(&kit);
        let mut near = vec![0u32; g.total_nodes()];
        // A `v2` cut at (700, 700).
        super::stamp_own_cut(&kit, &g, 3, rect(670, 670, 730, 730), &mut near, 1);
        // The `v1` sites are on `m1`: 140 from edge to edge one track away, aligned a stack.
        let v1 = |x, y| near[node(&g, &kit, 0, x, y) as usize];
        assert_eq!(
            [v1(700, 500), v1(700, 900), v1(500, 700), v1(900, 700)],
            [1, 1, 1, 1]
        );
        assert_eq!([v1(700, 700), v1(700, 300), v1(1100, 700)], [0, 0, 0]);
        // Without a same-net rule of the layer, no site of the cut's own pair.
        assert_eq!(near[node(&g, &kit, 1, 700, 500) as usize], 0);
    }

    #[test]
    fn a_via_pays_for_the_cut_of_the_access_via_its_path_starts_at() {
        use super::super::pins::{PinNode, PinPad};
        let fix = Fix {
            tech: tech_cut_layers(),
            ..Fix::new()
        };
        let kit = kit_cut_layers(&fix);
        let mut g = graph(&kit);
        // An access via whose cut is on `v1` at (700, `y`), and the price of the via of `v2` up
        // from `m2` at (700, 700) after it.
        let mut up = |y: i32| {
            g.pins.nodes = vec![PinNode {
                at: Point { x: 700, y },
                via: 0,
                net: ME,
                layer: 0,
                node: node(&g, &kit, 0, 700, y),
                off_grid: false,
                bottom: None,
                cut: Some(PinPad {
                    mask: None,
                    lib: 1,
                    rect: rect(670, y - 30, 730, y + 30),
                }),
                top: None,
            }];
            let pin = g.n_nodes;
            let top = node(&g, &kit, 2, 700, 700);
            with_view(&kit, &g, top, |view| {
                let v = node(&g, &kit, 1, 700, 700);
                let mut out = None;
                view.edges(v, &[pin], |u, cost, _| {
                    if u == top {
                        out = Some(cost);
                    }
                });
                out.unwrap()
            })
        };
        let free = up(100);
        assert_eq!(up(500), free + SPACE);
    }

    #[test]
    fn a_via_pays_for_a_cut_of_its_net_too_close_on_the_other_cut_layer_of_its_path() {
        let fix = Fix {
            tech: tech_cut_layers(),
            ..Fix::new()
        };
        let kit = kit_cut_layers(&fix);
        let g = graph(&kit);
        let top = node(&g, &kit, 2, 700, 700);
        // The price of the via up from `m2` at (700, 700) after a via of `v1` at (700, `y`).
        let up = |y: i32| {
            with_view(&kit, &g, top, |view| {
                let v = node(&g, &kit, 1, 700, 700);
                let back = [node(&g, &kit, 1, 700, y), node(&g, &kit, 0, 700, y)];
                let back = if y == 700 { &back[1..] } else { &back[..] };
                let mut out = None;
                view.edges(v, back, |u, cost, _| {
                    if u == top {
                        out = Some(cost);
                    }
                });
                out.unwrap()
            })
        };
        // 540 from edge to edge, and a stack of aligned cuts.
        let free = up(100);
        assert_eq!(up(700), free);
        // 140 from edge to edge, below the table's 200.
        assert_eq!(up(500), free + SPACE);
        assert_eq!(up(900), free + SPACE);
    }

    #[test]
    fn a_via_off_the_guide_pays_the_price_of_the_search_and_none_in_a_row_without_guides() {
        let fix = Fix::spaced();
        let kit = pad_kit(&fix, 70);
        let g = graph(&kit);
        let top = node(&g, &kit, 1, 700, 500);
        let up = || {
            with_view(&kit, &g, top, |view| {
                let v = node(&g, &kit, 0, 700, 500);
                let mut out = None;
                view.edges(v, &[], |u, cost, _| {
                    if u == top {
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

    /// The via up costs 16.
    const VIA: u64 = 16;

    /// The kit of the tests of the prices with pads of half side `half`.
    fn pad_kit(fix: &Fix, half: i32) -> Kit<'_> {
        let mut kit = fix.kit();
        let pad = rect(-half, -half, half, half);
        kit.pairs[0].bottom = pad;
        kit.pairs[0].top = pad;
        kit
    }

    /// `m1` over `m2`, no spacing rules, wrong-way steps on `m1` at every track of
    /// `m2`, factor 3.
    fn wrong_way_fix() -> Fix {
        Fix {
            tech: Tech::new(&[], &[], 1000, 1).0,
            xs: vec![0, 2000],
        }
    }

    fn wrong_way_kit(fix: &Fix) -> Kit<'_> {
        let mut kit = fix.kit();
        kit.layers[0].wrong_way = true;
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
        let mut out = None;
        view.edges(a, &[], |u, cost, _| {
            if u == b {
                out = Some(cost);
            }
        });
        out
    }

    #[test]
    fn an_edge_never_goes_back_to_the_node_the_best_path_came_from() {
        // `isExpandable` of the reference refuses the reverse of the last direction: a step along
        // the line, a via and a wrong-way step each leave the node they came from alone.
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let g = wrong_way_graph(&kit);
        let reaches = |from: u32, parent: Option<u32>, to: u32| {
            with_view(&kit, &g, to, |view| {
                let back: Vec<u32> = parent.into_iter().collect();
                let mut found = false;
                view.edges(from, &back, |u, _, _| found |= u == to);
                found
            })
        };
        let a = node(&g, &kit, 0, 700, 500);
        // A step along the line (m1 runs along x) and a wrong-way step to the next line.
        let (west, north) = (node(&g, &kit, 0, 500, 500), node(&g, &kit, 0, 700, 700));
        // A via up to m2.
        let up = node(&g, &kit, 1, 700, 500);
        for to in [west, north, up] {
            assert!(reaches(a, None, to), "the edge exists with no parent");
            assert!(
                reaches(a, Some(node(&g, &kit, 0, 900, 500)), to),
                "another parent leaves it"
            );
            assert!(
                !reaches(a, Some(to), to),
                "the edge back to the parent is gone"
            );
        }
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
    fn a_wire_of_a_route_adds_its_line_and_the_line_of_the_layer_above_at_both_ends() {
        let fix = wrong_way_fix();
        let mut kit = fix.kit();
        kit.layers[1].wrong_way = true;
        let rect = Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 2000, y: 2000 },
        };
        let uses = |l: usize, a: Point, b: Point| {
            let mut u: Vec<LayerUse> = kit.layers.iter().map(|_| LayerUse::default()).collect();
            super::force_route_wire(&kit, &mut u, l, a, b, rect);
            u
        };
        // A wire of the preferred direction: its line, and the lines of its two ends above.
        let u = uses(0, Point { x: 350, y: 550 }, Point { x: 950, y: 550 });
        assert_eq!(u[0].forced, [550, 550]);
        assert_eq!(u[1].forced, [350, 950]);
        // A wire across the preferred direction: one line above, the two ends on its layer.
        let u = uses(0, Point { x: 350, y: 550 }, Point { x: 350, y: 1150 });
        assert_eq!(u[0].forced, [550, 1150]);
        assert_eq!(u[1].forced, [350, 350]);
        // A wire that crosses the window adds its line at the edges of the window.
        let u = uses(0, Point { x: -500, y: 550 }, Point { x: 3000, y: 550 });
        assert_eq!(u[1].forced, [0, 2000]);
        // A wire off the window adds nothing.
        let u = uses(0, Point { x: 350, y: 2550 }, Point { x: 950, y: 2550 });
        assert!(u.iter().all(|l| l.forced.is_empty() && l.coords.is_empty()));
    }

    #[test]
    fn a_via_of_a_route_adds_the_lines_of_both_its_layers() {
        let fix = wrong_way_fix();
        let mut kit = fix.kit();
        kit.layers[1].wrong_way = true;
        let at = Point { x: 350, y: 550 };
        let uses = |bottom, top| {
            let mut u: Vec<LayerUse> = kit.layers.iter().map(|_| LayerUse::default()).collect();
            super::force_route_via(&kit, &mut u, bottom, top, at);
            u
        };
        let u = uses(Some(0), Some(1));
        assert_eq!(u[0].forced, [550]);
        assert_eq!(u[1].forced, [350]);
        // A via that starts below the range: the line of the layer it lands on and its coordinate.
        let u = uses(None, Some(0));
        assert_eq!(u[0].forced, [550]);
        assert_eq!(u[0].coords, [350]);
        assert!(u[1].forced.is_empty(), "{:?}", u[1].forced);
    }

    #[test]
    fn a_pin_whose_via_starts_below_the_range_adds_no_line_on_the_layer_above() {
        let fix = wrong_way_fix();
        let mut kit = fix.kit();
        kit.layers[1].wrong_way = true;
        let at = Point { x: 350, y: 550 };
        let uses = |below: bool| {
            let mut u: Vec<LayerUse> = kit.layers.iter().map(|_| LayerUse::default()).collect();
            super::force_pin_point(&kit, &mut u, 0, at, below);
            u
        };
        // A pin on a layer of the range keeps the line of its coordinate on the layer above.
        let u = uses(false);
        assert_eq!(u[0].forced, [550]);
        assert_eq!(u[1].forced, [350]);
        // A pin whose via starts below the range has its own line and its coordinate as a node of
        // the layer it lands on only.
        let u = uses(true);
        assert_eq!(u[0].forced, [550]);
        assert_eq!(u[0].coords, [350]);
        assert!(u[1].forced.is_empty(), "{:?}", u[1].forced);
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
            let mut fix = Fix::new();
            fix.tech.layers[0].right_way_on_grid =
                on_grid.then_some(craft_db::library::RightWayOnGridOnly { check_mask: false });
            let kit = fix.kit();
            let mut uses: Vec<LayerUse> = kit.layers.iter().map(|_| LayerUse::default()).collect();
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
    fn a_via_at_an_off_grid_crossing_pays_the_grid_multiple_up_and_down() {
        // The point (300, 550) is on a track of `m2` and off the tracks of `m1`.
        let at = Point { x: 300, y: 550 };
        let fix = Fix::new();
        let kit = fix.kit();
        let mut uses: Vec<LayerUse> = kit.layers.iter().map(|_| LayerUse::default()).collect();
        super::force_point(&kit, &mut uses, 0, at);
        let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
        g.terminal(&kit, 0, at, ME);
        g.finish(&kit);
        let low = |x, y| node(&g, &kit, 0, x, y);
        let high = |x, y| node(&g, &kit, 1, x, y);
        let via = |off_track: u64, from: u32, to: u32| {
            GRID_PRICES.with(|c| c.set(Some((3, off_track, 64))));
            let cost = with_view(&kit, &g, from, |v| edge_cost(v, to, from));
            GRID_PRICES.with(|c| c.set(None));
            cost.unwrap()
        };
        // Up and down at the off-track row: two more grid multiples of the via.
        let (off_low, off_high) = (low(300, 550), high(300, 550));
        assert_eq!(
            via(3, off_high, off_low) - via(1, off_high, off_low),
            2 * 64
        );
        assert_eq!(
            via(3, off_low, off_high) - via(1, off_low, off_high),
            2 * 64
        );
        // A crossing on both tracks pays nothing extra.
        let (on_low, on_high) = (low(300, 500), high(300, 500));
        assert_eq!(via(3, on_high, on_low), via(1, on_high, on_low));
    }

    #[test]
    fn a_via_is_as_long_as_four_pitches_of_its_upper_layer() {
        // `FlexGridGraph::initGrid`: the height of a layer step is `VIACOST` times the pitch of the
        // layer above, so a via to a layer of twice the pitch costs twice as much, both ways.
        let fix = Fix::new();
        let mut kit = fix.kit();
        let cost = |kit: &Kit<'_>| {
            let mut uses: Vec<LayerUse> = kit.layers.iter().map(|_| LayerUse::default()).collect();
            super::force_point(kit, &mut uses, 0, Point { x: 300, y: 500 });
            let mut g = WindowGraph::build(kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
            g.terminal(kit, 0, Point { x: 300, y: 500 }, ME);
            g.finish(kit);
            let (low, high) = (node(&g, kit, 0, 300, 500), node(&g, kit, 1, 300, 500));
            GRID_PRICES.with(|c| c.set(Some((1, 1, 64))));
            let up = with_view(kit, &g, low, |v| edge_cost(v, high, low)).unwrap();
            let down = with_view(kit, &g, high, |v| edge_cost(v, low, high)).unwrap();
            GRID_PRICES.with(|c| c.set(None));
            (up, down)
        };
        let (up, down) = cost(&kit);
        kit.layers[1].layer_pitch = 400;
        assert_eq!(cost(&kit), (2 * up, 2 * down));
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
        assert_eq!(priced(&g, &Extra::default()), 48);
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
            outside_guide: 1,
            wrong_way_factor: factor,
            access_points: true,
            access_cost: 0,
            repair_access: false,
            stall: crate::detailed::stall::StallRule::OFF,
            iterations: 7,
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
                let s = a;
                let mut w = SearchWork::default();
                let found = w.run(view, [(s, 0)]).unwrap();
                let mut seen = Vec::new();
                let mut v = found.node;
                seen.push(v);
                while let Some(q) = w.parent(v) {
                    v = q;
                    seen.push(v);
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
            for m in &mut g.marks.wire_space {
                *m = owner(next(4));
            }
            for m in &mut g.marks.via_space {
                *m = owner(next(4));
            }
            let nodes = g.n_nodes as usize;
            let (src, dst) = (next(nodes as u64) as u32, next(nodes as u64) as u32);
            with_view(&kit, &g, dst, |view| {
                let n = g.n_nodes as usize;
                let mut adj: Vec<Vec<(u32, u64)>> = vec![Vec::new(); n];
                for v in 0..n as u32 {
                    view.edges(v, &[], |u, cost, _| adj[v as usize].push((u, cost)));
                }
                let s = src;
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
                let t = dst;
                let mut w = SearchWork::default();
                let found = w.run(view, [(s, 0)]).unwrap();
                assert_eq!(found.cost, dist[t as usize], "case {case}");
                let mut v = found.node;
                while let Some(q) = w.parent(v) {
                    let (a, b) = (v, q);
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
        let n = view.nodes;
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

    /// The graph of the wrong-way fixture with `n` pin nodes of net `ME` at random nodes of the
    /// first layer, and random marks on the pin nodes and the sites.
    fn with_pins(kit: &Kit<'_>, seed: &mut u64, n: usize) -> WindowGraph {
        let mut next = |m: u64| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            *seed % m
        };
        let mut g = wrong_way_graph(kit);
        let on_layer0 = g.grids[0].nodes() as u64;
        for _ in 0..n {
            let node0 = g.grids[0].base + next(on_layer0) as u32;
            let (_, at) = g.point_of(kit, node0);
            let at_node = g.grid_node(kit, 0, at).unwrap();
            if g.pins.at_node(at_node).next().is_none() {
                g.push_test_pin(kit, ME, 0, at);
            }
        }
        for k in 0..g.pins.nodes.len() {
            g.pins.nodes[k].off_grid = next(2) == 0;
            let owner = |r: u64| match r {
                0 => OTHER,
                1 => ME,
                _ => EMPTY,
            };
            g.marks.pin[k].short = owner(next(4));
            g.marks.pin[k].space = owner(next(3));
        }
        for m in &mut g.marks.wire_space {
            *m = if next(4) == 0 { OTHER } else { EMPTY };
        }
        g
    }

    #[test]
    fn the_heuristic_with_pin_nodes_is_consistent_and_least_cost_from_a_node_or_a_pin() {
        // A search ends at a pin node (a stop price at it, the via on the edge into it) and
        // starts at a grid node or at a pin node (the via on the edge out of it): on every edge
        // `h(v) <= c + h(u)`, and the search costs what the search with no heuristic costs.
        let fix = wrong_way_fix();
        let kit = wrong_way_kit(&fix);
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut from_pin = 0;
        for case in 0..40 {
            let g = with_pins(&kit, &mut seed, 6);
            let pins = g.pins.nodes.len() as u32;
            assert!(pins >= 2);
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let dst = g.n_nodes + (seed % u64::from(pins)) as u32;
            let src = if case % 2 == 0 {
                g.n_nodes + ((seed >> 20) % u64::from(pins)) as u32
            } else {
                ((seed >> 20) % u64::from(g.n_nodes)) as u32
            };
            from_pin += usize::from(src >= g.n_nodes);
            let stop = [0, 5, 40][(seed >> 40) as usize % 3];
            with_view_full(
                &kit,
                &g,
                dst,
                &Extra::default(),
                (stop, Some([16, 40, 70][(seed >> 50) as usize % 3])),
                |view| {
                    let adj = all_edges(view);
                    let t = dst;
                    assert!(view.heuristic(t) <= u64::from(stop), "case {case}");
                    let s = src;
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
                    assert_eq!(found.node, t, "case {case}");
                    assert_eq!(
                        found.cost,
                        dist[t as usize] + u64::from(stop),
                        "case {case}"
                    );
                },
            );
        }
        assert!(from_pin >= 10, "{from_pin}");
    }

    #[test]
    fn the_edge_of_a_pin_node_costs_the_via_with_the_marks_of_its_pads_and_the_grid_multiple_off_the_tracks()
     {
        let fix = Fix::spaced();
        let kit = pad_kit(&fix, 50);
        let mut g = graph(&kit);
        let at = Point { x: 500, y: 500 };
        let pin = g.push_test_pin(&kit, ME, 0, at);
        let pin_state = g.n_nodes + pin;
        let up = |g: &WindowGraph| {
            with_view(&kit, g, g.n_nodes + pin, |view| {
                let mut out = Vec::new();
                view.edges(pin_state, &[], |u, c, _| {
                    out.push((u, c));
                });
                out
            })
        };
        let n = node(&g, &kit, 0, 500, 500);
        // The via alone, and one edge up to the node under the pin.
        assert_eq!(up(&g), [(n, VIA)]);
        // Metal of another net on its pad: a short and a spacing price.
        g.marks.pin[pin as usize].short = OTHER;
        assert_eq!(up(&g), [(n, VIA + 64)]);
        g.marks.pin[pin as usize].space = OTHER;
        assert_eq!(up(&g), [(n, VIA + 64 + SPACE)]);
        // The metal of the net itself is no conflict.
        g.marks.pin[pin as usize].short = ME;
        g.marks.pin[pin as usize].space = ME;
        assert_eq!(up(&g), [(n, VIA)]);
        // Off the tracks the length of the via is the grid multiple of it (4 in the fixture).
        g.pins.nodes[pin as usize].off_grid = true;
        assert_eq!(up(&g), [(n, 4 * VIA)]);
    }

    #[test]
    fn a_search_from_a_pin_to_a_pin_pays_each_access_via_once_and_a_pin_that_is_no_target_is_a_dead_end()
     {
        let fix = Fix::new();
        let kit = fix.kit();
        let mut g = graph(&kit);
        let pin_at = |g: &mut WindowGraph, x| g.push_test_pin(&kit, ME, 0, Point { x, y: 500 });
        let (a, b, c) = (
            pin_at(&mut g, 300),
            pin_at(&mut g, 900),
            pin_at(&mut g, 500),
        );
        let (a_state, b_node) = (g.n_nodes + a, g.n_nodes + b);
        let cost = with_view(&kit, &g, b_node, |view| {
            // The pin at 500 is between them and no target: no edge ends there.
            let mut into_c = false;
            for v in 0..g.n_nodes {
                view.edges(v, &[], |u, _, _| into_c |= u == g.n_nodes + c);
            }
            assert!(!into_c);
            let mut w = SearchWork::default();
            let found = w.run(view, [(a_state, 0)]).unwrap();
            assert_eq!(found.node, b_node);
            found.cost
        });
        // The via off the first pin, 600 DBU of wire (3 pitches of 16 units), the via onto the
        // second.
        assert_eq!(cost, VIA + 48 + VIA);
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
                (stop, Some([16, 40, 70][next(3) as usize])),
                |view| {
                    let adj = all_edges(view);
                    let t = dst;
                    assert!(view.heuristic(t) <= u64::from(stop), "case {case}");
                    let s = src;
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
                Some([16, 40, 70][next(3) as usize]),
                |view| {
                    assert_eq!(view.more.len(), (n_terms - 1).min(super::FULL_AIMS));
                    let adj = all_edges(view);
                    for &(n, stop) in &terms {
                        let t = n;
                        assert!(view.heuristic(t) <= u64::from(stop), "case {case}");
                    }
                    let s = src;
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
                            let d = dist[n as usize];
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
        let fix = Fix::new();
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
                tracks.then_some(16),
                |view| {
                    let mut w = SearchWork::default();
                    let found = w.run(view, [(a, 0)]).unwrap();
                    (found.cost, w.pops)
                },
            )
        };
        let ((c0, old), (c1, new)) = (pops(false), pops(true));
        assert_eq!(c0, c1, "the least cost is the same");
        assert!(new * 5 <= old * 3, "pops {old} -> {new}");
    }

    #[test]
    fn a_pair_on_one_layer_and_two_tracks_pops_far_fewer_states_with_the_track_change() {
        // met2 is vertical with no wrong-way steps: two nodes on different columns of it need two
        // vias, which the distance alone does not know.
        let fix = Fix::new();
        let kit = fix.kit();
        let g = graph(&kit);
        let (a, b) = (node(&g, &kit, 1, 300, 1100), node(&g, &kit, 1, 1500, 1100));
        let pops = |tracks: bool| {
            with_view_full(
                &kit,
                &g,
                b,
                &Extra::default(),
                (0, tracks.then_some(16)),
                |view| {
                    let mut w = SearchWork::default();
                    let found = w.run(view, [(a, 0)]).unwrap();
                    (found.cost, w.pops)
                },
            )
        };
        let ((c0, old), (c1, new)) = (pops(false), pops(true));
        assert_eq!(c0, c1, "the least cost is the same");
        assert!(new * 5 <= old * 3, "pops {old} -> {new}");
    }

    /// A met1 access pad, a wrong-way step to the neighbouring track and a via up, on a layer
    /// whose polygons must hold 120000 square units: the polygon is below it, and what the fix
    /// adds lies on a track, never along the step between two tracks.
    /// The wires after the minimum-area fix of a step on `m1` from (900, 500) to (900, 700) with
    /// a via at its end, on a window whose marks `prep` sets first, and the ends grown.
    #[allow(
        clippy::too_many_lines,
        reason = "a hand-made technology, input and route in one helper"
    )]
    fn grow_min_area(
        pin_metal: Vec<(u8, Rect)>,
        access: Option<u32>,
        prep: impl FnOnce(&Kit<'_>, &mut WindowGraph),
    ) -> (u64, Vec<RoutedWire>) {
        use craft_db::library::Direction;

        use super::super::{DetailedInput, DetailedLayer, DetailedNet, Terminal};
        use super::{RoutedVia, Router, fix_min_area};
        use crate::access::{AccessVia, Piece};

        let layer = |name: &str, kind, direction| Layer {
            masks: None,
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
        };
        let kit = fix.kit();
        let mut g = graph(&kit);
        prep(&kit, &mut g);
        let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
        let pad = rect(-50, -50, 50, 50);
        let input = DetailedInput {
            held: crate::detailed::held::Held::default(),
            xs: fix.xs.clone(),
            ys: fix.xs.clone(),
            pin_layers: Vec::new(),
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
                generated: false,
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
            masks: crate::masks::WireMasks::default(),
        };
        let net = DetailedNet {
            id: 1,
            terminals: vec![Terminal {
                at: Point { x: 900, y: 500 },
                layer: 0,
                via: access,
            }],
            wires: Vec::new(),
            vias: Vec::new(),
            alts: Vec::new(),
            pin_metal,
            class: crate::detailed::NetClass::default(),
            via_only: Vec::new(),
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
            a: Point { x: 900, y: 500 },
            b: Point { x: 900, y: 700 },
        }];
        let vias = [RoutedVia {
            via: 0,
            at: Point { x: 900, y: 700 },
        }];
        let grown = fix_min_area(&mut router, &net, &[0], &[], &[], &mut wires, &vias);
        (grown, wires)
    }

    #[test]
    fn the_minimum_area_of_a_pad_and_a_step_grows_a_wire_on_a_track() {
        let (grown, wires) = grow_min_area(Vec::new(), Some(0), |_, _| {});
        assert_eq!(grown, 1, "{wires:?}");
        assert_eq!(wires.len(), 2, "{wires:?}");
        let added = wires[1];
        assert_eq!(added.layer, 0);
        assert_eq!(added.a.y, added.b.y, "along the layer: {added:?}");
        assert_eq!((added.a.y - 100) % 200, 0, "on a track: {added:?}");
    }

    #[test]
    fn a_via_on_a_pin_that_holds_the_minimum_area_gets_no_patch() {
        // The pin on m1 is 400 x 500 = 200000 units, above the 120000 of the layer, and the
        // step and its pad lie on it.
        let pin = rect(700, 300, 1100, 800);
        let (grown, wires) = grow_min_area(vec![(0, pin)], Some(0), |_, _| {});
        assert_eq!(grown, 0, "{wires:?}");
        assert_eq!(
            wires,
            vec![RoutedWire {
                layer: 0,
                a: Point { x: 900, y: 500 },
                b: Point { x: 900, y: 700 },
            }]
        );
    }

    #[test]
    fn a_pin_below_the_minimum_area_counts_in_the_polygon_and_gets_a_patch() {
        // A pin 600 x 100 = 60000 units beside the step: the polygon is 80000 units, so the
        // patch still comes, and the merged polygon reaches the area.
        let pin = rect(600, 450, 1200, 550);
        let (grown, wires) = grow_min_area(vec![(0, pin)], Some(0), |_, _| {});
        assert_eq!(grown, 1, "{wires:?}");
        assert_eq!(wires.len(), 2, "{wires:?}");
        let mut list: Vec<(Rect, bool)> = vec![(pin, false), (rect(850, 650, 950, 750), false)];
        for w in &wires {
            list.push((
                rect(
                    w.a.x.min(w.b.x) - 50,
                    w.a.y.min(w.b.y) - 50,
                    w.a.x.max(w.b.x) + 50,
                    w.a.y.max(w.b.y) + 50,
                ),
                false,
            ));
        }
        let geom = sc_drc::poly::build(&list).unwrap();
        assert!(geom.area >= 120_000, "{} {wires:?}", geom.area);
        // The wire the bare step needs is longer: the pin supplied part of the area.
        let (_, bare) = grow_min_area(Vec::new(), Some(0), |_, _| {});
        let len = |w: &RoutedWire| (w.a.x - w.b.x).abs() + (w.a.y - w.b.y).abs();
        assert!(len(&wires[1]) < len(&bare[1]) + 1000, "{wires:?} {bare:?}");
    }

    #[test]
    fn the_stub_for_the_minimum_area_takes_the_side_with_the_lower_cost_when_both_have_metal() {
        // The step ends at (900, 700): the pad is there and the stub grows along y = 700. Metal
        // of another net lies on every step to the east and on one step to the west, so neither
        // side is free; the reference prices the patch box of each side by the shape costs it
        // meets (`routeNet_postAstarAddPathMetal_isClean`) and takes the cheaper, the west.
        let (grown, wires) = grow_min_area(Vec::new(), Some(0), |kit, g| {
            let row = |g: &WindowGraph, c: usize| {
                let gr = &g.grids[0];
                let i = gr.lines.binary_search(&700).unwrap();
                gr.base as usize + i * gr.coords.len() + c
            };
            let c = g.grids[0].coords.binary_search(&900).unwrap();
            for k in c..g.grids[0].coords.len() - 1 {
                let n = row(g, k);
                g.marks.wire_space[n] = OTHER;
            }
            let n = row(g, c - 1);
            g.marks.wire_space[n] = OTHER;
            let _ = kit;
        });
        assert_eq!(grown, 1, "{wires:?}");
        let added = wires[1];
        assert!(
            added.a.x.min(added.b.x) < 900 && added.a.x.max(added.b.x) <= 900,
            "the stub goes west: {added:?}"
        );
    }

    #[test]
    fn a_planar_terminal_on_a_small_pin_of_the_lowest_layer_gets_a_patch() {
        // A cell pin of 100 x 100 under the planar terminal: with the step and the pad the
        // polygon is below the 120000 of the layer.
        let pin = rect(850, 450, 950, 550);
        let (grown, wires) = grow_min_area(vec![(0, pin)], None, |_, _| {});
        assert_eq!(grown, 1, "{wires:?}");
        assert_eq!(wires.len(), 2, "{wires:?}");
        assert_eq!(wires[1].a.y, wires[1].b.y, "{wires:?}");
    }

    #[test]
    fn a_planar_terminal_on_a_pin_that_holds_the_minimum_area_gets_no_patch() {
        let pin = rect(700, 300, 1100, 800);
        let (grown, wires) = grow_min_area(vec![(0, pin)], None, |_, _| {});
        assert_eq!(grown, 0, "{wires:?}");
        assert_eq!(wires.len(), 1, "{wires:?}");
    }

    #[test]
    fn the_patch_of_an_l_shaped_pin_starts_at_the_metal_on_its_track() {
        // The foot of the pin runs east at y = 500; the patch lies on y = 700, where the metal
        // of the polygon ends at x = 950. It must not reach over to the box of the pin.
        let arm = rect(850, 450, 950, 750);
        let foot = rect(950, 450, 1150, 550);
        let (grown, wires) = grow_min_area(vec![(0, arm), (0, foot)], None, |_, _| {});
        assert_eq!(grown, 1, "{wires:?}");
        let added = wires[1];
        // Arm 30000 and foot 20000: the pad and the step add nothing, 70000 units are missing.
        assert_eq!(
            (added.a, added.b),
            (Point { x: 900, y: 700 }, Point { x: 1600, y: 700 }),
            "{wires:?}"
        );
    }

    #[test]
    fn the_patch_does_not_cross_a_gap_of_the_pin_that_holds_metal_of_another_net() {
        // A U-shaped pin: its second arm reaches the track y = 700 east of the gap 950..1200,
        // and metal of another net lies in the gap. The stub goes west and stops at the pad.
        let arm = rect(850, 450, 950, 750);
        let foot = rect(950, 450, 1300, 550);
        let post = rect(1200, 450, 1300, 750);
        let pin = vec![(0, arm), (0, foot), (0, post)];
        let (grown, wires) = grow_min_area(pin, None, |_, g| {
            let gr = &g.grids[0];
            let i = gr.lines.binary_search(&700).unwrap();
            let c = gr.coords.binary_search(&900).unwrap();
            let n = gr.base as usize + i * gr.coords.len() + c;
            g.marks.wire_space[n] = OTHER;
        });
        assert_eq!(grown, 1, "{wires:?}");
        let added = wires[1];
        // 85000 units of 120000: 350 more at the width of 100.
        assert_eq!(
            (added.a, added.b),
            (Point { x: 550, y: 700 }, Point { x: 900, y: 700 }),
            "{wires:?}"
        );
    }

    /// The cost of the wrong-way step at the coordinate of a terminal off the tracks, taken by the
    /// net `ME`, when the terminal belongs to the net `owner`.
    fn private_step(owner: u32) -> Option<u64> {
        let fix = wrong_way_fix();
        let mut kit = wrong_way_kit(&fix);
        kit.layers[1].wrong_way = true;
        let at = Point { x: 350, y: 550 };
        let mut uses: Vec<LayerUse> = (0..2)
            .map(|_| LayerUse {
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

    /// The polygons of rectangles by the plain method: a flood fill over every pair, the groups
    /// in the order of their least member.
    fn polygons_by_flood_fill(
        rects: &[(craft_core::geom::Rect, Option<usize>)],
    ) -> Vec<Vec<usize>> {
        let mut seen = vec![false; rects.len()];
        let mut out = Vec::new();
        for first in 0..rects.len() {
            if seen[first] {
                continue;
            }
            seen[first] = true;
            let mut group = vec![first];
            let mut at = 0;
            while at < group.len() {
                let a = group[at];
                at += 1;
                for b in 0..rects.len() {
                    if !seen[b] && super::touches(rects[a].0, rects[b].0) {
                        seen[b] = true;
                        group.push(b);
                    }
                }
            }
            group.sort_unstable();
            out.push(group);
        }
        out
    }

    /// A net with many polygons, such as one with thousands of separate pin shapes: the grouping
    /// asks for each member once, not once per polygon.
    #[test]
    fn the_grouping_work_does_not_grow_with_the_number_of_polygons() {
        let n = 2_000;
        for polygons in [1, 50, n] {
            let mut asked = 0usize;
            let groups = super::group_by_root(n, |i| {
                asked += 1;
                i % polygons
            });
            assert_eq!(groups.len(), polygons);
            assert_eq!(asked, n, "{polygons} polygons");
        }
    }

    #[test]
    fn many_polygons_group_as_a_flood_fill_over_every_pair_does() {
        use craft_core::geom::{Point, Rect};
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        for case in 0..60 {
            // A sparse field gives many polygons, a dense one a few large ones.
            let (count, span) = [(300, 20_000), (300, 3_000), (40, 600), (1, 10)][case % 4];
            let rects: Vec<(Rect, Option<usize>)> = (0..count)
                .map(|k| {
                    let (x, y) = (next(span) as i32, next(span) as i32);
                    let (w, h) = (1 + next(60) as i32, 1 + next(60) as i32);
                    let r = Rect {
                        lo: Point { x, y },
                        hi: Point { x: x + w, y: y + h },
                    };
                    (r, (k % 3 == 0).then_some(k))
                })
                .collect();
            let got = super::polygons_of(&rects);
            assert_eq!(got, polygons_by_flood_fill(&rects), "case {case}");
            assert_eq!(got.iter().map(Vec::len).sum::<usize>(), rects.len());
            if case % 4 == 0 {
                assert!(got.len() > 50, "case {case}: {} polygons", got.len());
            }
        }
    }
}
