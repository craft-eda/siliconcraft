//! The repair of the first pass: rip-up and reroute in clips, driven by the violations of `sc-drc`
//! and by the table of `strategy.rs`.
//!
//! The scheme is the search and repair of `TritonRoute` (A. B. Kahng, L. Wang, B. Xu, IEEE TCAD
//! 2021, doi 10.1109/TCAD.2020.3003234) with the queue of `TritonRoute-WXL` (IEEE TCAD 2022, doi
//! 10.1109/TCAD.2021.3079268, Alg. 11 and 12), and the table, the tiling and the acceptance of
//! the clips are those of its implementation in `OpenROAD` at the pinned commit
//! (`src/drt/src/dr/FlexDR.cpp`, `FlexDR_init.cpp`, `FlexDR_maze.cpp`, `FlexDR_end.cpp`).
//!
//! **Iteration** `k` = 0, 1, 2, ... reads row `k` of the table (`strategy::TABLE`; row 0 is the first
//! pass, run from the wires of track assignment outside the clip with the members and terminals
//! of `initdr.rs`, written back whatever it ends with):
//! 1. The clips are the squares of `size` `GCell`s of a grid that starts `offset` `GCell`s from
//!    the die edge (`strategy::clips`). A clip runs when a violation lies within the distance
//!    `strategy::DRC_SAFE_DIST` of it; in row 0 every clip runs. The violations that
//!    meet a clip are its markers (`clip_violations`: the box meets the area of the clip).
//! 2. The clips are coloured by the parity of their column and of their row (the batches of the
//!    reference: two clips of one colour have a clip between them). Per colour: the plans in parallel (what each ripped net
//!    loses inside the clip and where its kept metal meets what it loses), one edit of the shapes
//!    for the colour (the clips in order), the routes in parallel, one edit for the colour again.
//!    A clip reads the shapes of the engine, which do not change while its colour runs, and its
//!    own nets.
//! 3. Every net with metal in a clip is a member of its queue. The row's mode says which start
//!    the queue: `Drc` the owners of the markers, from the metal they have now; `NearDrc` the
//!    nets with a shape on the layer of a marker within two widths of it; `All` every net. A net
//!    of the last two starts empty: it has no metal in the marks or in the checker of the clip
//!    until it is routed, and its preferred access vias stay reserved. A member that keeps its
//!    metal is routed when a violation of the clip names it.
//! 4. A net is ripped up and routed again among the current metal of the others, the search
//!    priced by the row (a conflict with the metal of a net, with a shape that is no net, a
//!    marker), and the new metal stays whatever it leaves (WXL Alg. 11). The violations of the
//!    new metal are markers for the later searches, their counts decay by the factor of the row
//!    after every reroute (WXL Alg. 12), and the other owners of the violations at the new metal
//!    go to the end of the queue, and the net itself when it owns one. An entry of the queue
//!    carries the number of reroutes of its net when it was made and is skipped when the net has
//!    been routed since; in a `Drc` row it is also skipped when the net and the net that made it
//!    were both checked clean after the last route. The first entries are the owners of the
//!    markers by net, or the nets that start empty by markers, pins and the area of their pins.
//!    A net is routed at most `maze_end_iter` times in a clip. A net whose search finds no path keeps its old metal.
//! 5. A clip keeps its final state. It is written back when the violations it holds are no more
//!    than at its start (at most five times as many in an `All` row), counted over the clip grown
//!    by the safe distance; else the best state it reached is, when that holds fewer violations
//!    than the start, and without one its old metal stays.
//! 6. The regions of the check whose shapes changed are checked again; the others keep their
//!    violations.
//!
//! **Stop.** No violation left, or the last row of the table (`iterations`, at most row 64), or
//! no progress over a block of rows (`stall.rs`, checked before each row from the counts of the
//! rows before it). The
//! state with the fewest violations is kept and restored at the end. A cancel of the job stops
//! the repair at its next check (before each clip, plan, claim and check window of a colour, and
//! inside a clip every 1024 nodes of a search, see `SearchWork::watch`):
//! the iteration it stops is dropped and the end is that of the last row, with the state of the
//! fewest violations of the iterations that ended (`RepairStop::Cancelled`). A cancel before the
//! first iteration ended has no state to keep and stays `KRN0003`.
//!
//! **Costs.** The search of a clip has the cost form of the reference: a step costs its length
//! times one plus the multiples of the row for the flags it meets, `drc_cost` for the metal of
//! a net (a short or a spacing mark: one flag, whatever the rule), `fixed_cost` for a shape that
//! is no net and `marker_cost` for a marker count above zero; a via is `VIA_PITCHES` pitches
//! long and pays the same multiples of that. A step against the direction of a layer or off the tracks costs three times its length (`GRID_COST`), and the steps lie on every track; outside the rows that follow guides no edge pays for the guide. A marker is not a place: it raises the count of the
//! step and via sites that the route objects under it (the wire and via shapes of the clip's
//! members that meet it) stand on, by 10 up to 255; the count falls to its integer part times
//! the decay of the row after every reroute, so a marker lasts ten reroutes. The first routes of
//! the first pass keep their flat prices (`Prices::per_length` false); its queue has those of row 0.
//!
//! **Parallel.** Plans and routes per clip of a colour, the check per region, the polygons of an
//! edit per run, the sorts (the changed violations, the markers). The step between two iterations
//! costs in proportion to its own work: the regions to check again come from a bin index of the
//! regions queried by the dirty rectangles; the violation list and the count per rule change by
//! the lists of the regions checked again (one sort of that change and one block copy of the
//! entries that stay); the clip list comes from a bin index of the violations; the colouring bins
//! only the blocks of a clip; the nets a colour rips are flagged in one array of the nets that is
//! allocated once; the best state copies the nets whose metal changed since it was last taken.
//! The serial parts are the edits of the shape store (in the shapes the iteration changes, in clip order), the
//! take-out of the shapes of a ripped net from its list (a search per shape and one move of the
//! entries behind the first), the queue of a clip (inherently
//! ordered: each net is routed among the results of the nets before it) and the copy of the best
//! state (in the nets changed). A plan walks the metal of its net once per clip that rips it, so
//! that part grows with the size of a net and not the design.
//! The result does not depend on the thread count: a clip reads the store as its colour began
//! and the edits run in clip order. The repair holds no engine of every shape: the layout is a
//! `sc_drc::Store` (shapes, polygon numbers, bins), edited in place, and each clip, claim and
//! check window builds the local engine of the whole polygons within its halo inside its own task.
//! The violations are kept per check window, so an edit checks again only the windows it touched.
//! Peak memory beyond the routes and the store: the routes of
//! the best state (changed nets copied again), and threads times the largest clip graph and the
//! local engines of one clip or window (the clips of a colour are sorted by the terminals of their plans, costly first). The
//! clip engine keeps the dead shapes of its edits: up to `maze_end_iter` times 2 times the metal
//! of the members of the clip.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "the notation of the graph: layers, coordinates, windows; counts below 2^31 of a pass; prices from knobs"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_api::progress::route_detailed_iter;
use craft_core::dsu::Dsu;
use craft_core::geom::{Point, Rect};
use craft_db::library::{EnclosureSide, LayerKind};

use craft_kernel::Job;
use sc_drc::{Class, Engine, Owner, Rule, Shape, Store, Tech, Violation};
use std::sync::atomic::{AtomicBool, Ordering};

use super::counters::{Counters, lap, ns_since};
use super::flows::{self, ClipGrowth, Crossing, Flow, FlowState, GBox, GuideMarker};
use super::graph::{Kit, LayerUse, Marks, WindowGraph};
use super::incr::ClipMarks;
use super::initdr;
use super::prep::{NetGuide, cell_of, gap};
use super::saved::{self, Carried, Saved};
use super::strategy::{self, RipUp, Row};
use super::via_only::{edge_point, patch_ok};
use super::window::{
    Extra, FIXED_ONE, PieceRoute, Prices, Router, Search, Term, fix_line_ends, fix_min_area,
    forbid_planar, force_pin_point, force_route_via, force_route_wire, grow_tree, grown,
    mark_engine, mark_route, moved, touches, via_pad, wire_past,
};
use super::{DetailedInput, DetailedOptions, RoutedNet, RoutedVia, RoutedWire, Terminal};
use crate::access::Phased;
use crate::rows::{RowEnd, RowUnits, Track, classes};

/// The cost units of one cost of the table: the price of a track pitch of detour.
const UNIT: u64 = 16;
/// The length of a via in track pitches (`VIACOST` of the reference).
const VIA_PITCHES: u64 = 4;
/// The multiple of its length that an edge off the grid pays on top of its length (`GRIDCOST` of
/// the reference): a step against the direction of a layer, or along a line that is no track.
const GRID_COST: u64 = 2;

/// The counts after one iteration (iteration 0 is row 0).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepairIter {
    /// The iteration.
    pub iteration: u32,
    /// The mode of the row of the iteration; `None` for row 0.
    pub mode: Option<RipUp>,
    /// The flow of the iteration (`flows::Flow::name`); empty for row 0.
    pub flow: &'static str,
    /// The violations per rule kind with any, in the order of [`Rule::ALL`].
    pub rules: Vec<(Rule, u64)>,
    /// All violations.
    pub violations: u64,
    /// The clips run.
    pub windows: u64,
    /// Their colours.
    pub colours: u64,
    /// The nets routed, counted per clip.
    pub ripped: u64,
    /// The nets whose work a clip that gave its old metal back (a refused clip) gave back.
    pub refused_work: u64,
    /// The searches that found no path: the net kept its old metal.
    pub failed_searches: u64,
    /// The clips that ran: the clips with a net to route.
    pub clips_run: u64,
    /// The clips that gave their old metal back: they held more violations than the row allows
    /// at their end.
    pub refused: u64,
    /// The most times one net was routed in one clip.
    pub most_tries: u32,
    /// The wire length of the routes, centre lines, in DBU.
    pub wire_dbu: u64,
    /// The vias of the routes; the access vias of the pins with a set of points are counted when
    /// the repair chooses the point again (`repair_access`), the others are left out.
    pub vias: u64,
    /// The pins the repair moved to another access point.
    pub moved: u64,
    /// The nets that lost metal that only closed a loop in the iteration.
    pub loops_cut: u64,
    /// The nets with a loop the iteration left: the check cannot judge them, or the removal
    /// made the last iteration worse.
    pub loops_kept: u64,
}

/// One finished iteration, handed to the caller of the repair when the iteration ends (the report
/// holds the same counts at the end of the run).
#[derive(Clone, Copy, Debug)]
pub struct IterDone<'a> {
    /// The counts of the iteration.
    pub iter: &'a RepairIter,
    /// The row of the strategy table the iteration ran (0 for row 0).
    pub row: u32,
    /// The wire length in DBU by routing layer, lowest first.
    pub wire_by: &'a [u64],
    /// The vias by the routing layer below their cut, lowest first.
    pub vias_by: &'a [u64],
    /// The side of a clip in `GCell`s (0 for row 0).
    pub clip_size: u32,
    /// The states the searches of the iteration expanded.
    pub pops: u64,
    /// The busy time of the clips in nanoseconds, summed over the threads.
    pub busy_ns: u64,
    /// The wall time of the iteration in nanoseconds (0 for row 0).
    pub wall_ns: u64,
    /// The counters of the iteration.
    pub ctr: &'a Counters,
}

/// Why the repair stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepairStop {
    /// No violation left.
    Clean,
    /// The last row of the table that runs (`iterations`) is done.
    #[default]
    Iterations,
    /// The job was cancelled after the first iteration ended: the iteration it stopped is
    /// dropped and the best state of the iterations that ended is kept.
    Cancelled,
    /// An ECO has no changed net open and no more violations than the design had before the
    /// change (`route_eco`, `allowed`), and some are left.
    Settled,
    /// An ECO has no violation of its own left, but a changed net is still open and no row
    /// is left that routes it again.
    Open,
    /// No progress over a block of rows (`route.detailed.stall_violations`,
    /// `route.detailed.stall_share`, [`super::stall`]); the best state is kept.
    Stall,
}

impl RepairStop {
    /// The name of the rule, as the output and the note spell it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Settled => "settled",
            Self::Iterations => "iterations",
            Self::Cancelled => "cancelled",
            Self::Open => "open",
            Self::Stall => "stall",
        }
    }
}

/// The bits of a state rank that hold the open changed nets, the lowest ones.
struct EcoRank;

impl EcoRank {
    const OPEN_BITS: u32 = 20;
    const OPEN_MASK: u64 = (1 << Self::OPEN_BITS) - 1;
    /// The bit that ranks a state that does not end the ECO after every state that does.
    const NOT_DONE: u64 = 1 << 62;
}

/// The rank of a state of an ECO, lower is better: a state that ends the ECO (no changed net
/// open, no more violations than `allowed`) comes first; then the violations plus the open
/// changed nets, where an open net counts as one violation; then the fewer open nets. The state
/// kept is the least rank over the rows. An open net is one defect and a row that leaves
/// thousands of violations is not better for joining every pin, so the sum can keep a state
/// with an open net where the state that joins every pin has many more violations; the caller
/// sees the open net (`EcoReport`, `DetailedResult::opens`) and runs the ECO again.
fn eco_rank(open: u64, total: u64, allowed: u64) -> u64 {
    let open = open.min(EcoRank::OPEN_MASK);
    let done = open == 0 && total <= allowed;
    let sum = open.saturating_add(total).min((1 << 41) - 1);
    (if done { 0 } else { EcoRank::NOT_DONE }) | (sum << EcoRank::OPEN_BITS) | open
}

/// The report of the repair.
#[derive(Clone, Debug, Default)]
pub struct RepairReport {
    /// Per iteration, row 0 first.
    pub iterations: Vec<RepairIter>,
    /// The iteration whose state is kept.
    pub best: u32,
    /// Why it stopped.
    pub stop: RepairStop,
    /// The states the searches of each iteration expanded, indexed like `iterations`, 0 for the
    /// first pass.
    pub pops: Vec<u64>,
    /// The busy time of the clips of each iteration in nanoseconds, summed over the threads
    /// (the time inside the clip routing; the serial phases are not in it), indexed like
    /// `iterations`. It comes from a clock, is only a metric and is no part of a result.
    pub busy_ns: Vec<u64>,
    /// The last iteration that ran.
    pub stop_iteration: u32,
    /// The figures of the stall rule when it stopped the repair.
    pub stall: Option<super::stall::Stall>,
    /// The counters of the iterations.
    pub search: Counters,
    /// The counters of each iteration, indexed like `iterations` (rows that were not run by this
    /// call, those before a resume, are empty).
    pub row_ctr: Vec<Counters>,
    /// The resident set and its peak in KiB at the phase boundaries.
    pub rss: Vec<(&'static str, u64, u64)>,
    /// The last row sent and the stop, for the command to end the loop with the figures of
    /// the stored routes ([`crate::rows::RowEnd::finish`]); none when no row was sent.
    pub row_end: Option<RowEnd>,
    /// An ECO: the nets that kept their metal for a local join and fell back to losing all of it,
    /// by index into the input, ascending.
    pub eco_fell_back: Vec<u32>,
    /// The check tiles of the repair.
    pub tiles: u64,
    /// The tiles checked again after an edit, over all rows (the first check of every tile is
    /// not in it).
    pub rechecked_tiles: u64,
}

/// A net's routed metal with the shape of each piece in the engine: a wire's shape, a via's
/// first shape (its pieces follow in order).
#[derive(Clone, Debug, Default)]
pub(super) struct NetGeom {
    pub wires: Vec<(RoutedWire, u32)>,
    pub vias: Vec<(RoutedVia, u32)>,
}

/// The access points of the pins while the repair runs: the input after the windows (the points
/// they chose), the input with the sets, and the points the repair moved pins to.
#[derive(Clone, Copy)]
pub(super) struct Pins<'a> {
    /// The input after the windows.
    base: &'a DetailedInput,
    /// The input with the sets of points (`DetailedNet::alts`).
    sets: &'a DetailedInput,
    /// Per net its terminals now; empty while they are those of `base`.
    cur: &'a [Vec<Terminal>],
    /// The repair chooses the points again.
    on: bool,
}

impl<'a> Pins<'a> {
    /// No pin has a set: the terminals are those of `input`.
    #[cfg(test)]
    fn plain(input: &'a DetailedInput) -> Pins<'a> {
        Pins {
            base: input,
            sets: input,
            cur: &[],
            on: false,
        }
    }

    /// The terminals of net `net` now.
    fn terminals(&self, net: u32) -> &'a [Terminal] {
        terminals_now(self.cur, self.base, net as usize)
    }

    /// True when the repair may move pin `pin` of net `net`.
    fn has_set(&self, net: u32, pin: u32) -> bool {
        self.on && super::has_set(self.sets, net as usize, pin as usize)
    }

    /// The points of the set of a pin other than the one it is at.
    fn others(&self, net: u32, pin: u32) -> Vec<Terminal> {
        let n = &self.sets.nets[net as usize];
        let now = self.terminals(net)[pin as usize];
        std::iter::once(n.terminals[pin as usize])
            .chain(n.alts[pin as usize].iter().copied())
            .filter(|t| *t != now)
            .collect()
    }
}

/// The terminals of net `net` now: those of `cur` once a pin moved (it holds the whole list),
/// else those of `base`.
pub(super) fn terminals_now<'a>(
    cur: &'a [Vec<Terminal>],
    base: &'a DetailedInput,
    net: usize,
) -> &'a [Terminal] {
    match cur.get(net) {
        Some(c) if !c.is_empty() => c,
        _ => &base.nets[net].terminals,
    }
}

/// What a ripped net loses in a window and what it keeps.
#[derive(Clone, Debug, Default)]
struct RipPlan {
    /// The net index.
    net: u32,
    /// The net starts empty (the mode of the row rips it up front: every net, or those with a
    /// shape on the layer of a violation within two widths of it). The others keep their metal
    /// until a violation names them.
    empty: bool,
    /// The shapes of the wires it loses.
    remove_wires: Vec<u32>,
    /// The first shapes of the vias it loses.
    remove_vias: Vec<u32>,
    /// The parts of the lost wires outside the window, added back.
    keep: Vec<RoutedWire>,
    /// The parts of the lost wires inside the window, added back if the search fails.
    inside: Vec<RoutedWire>,
    /// The lost vias, added back if the search fails.
    inside_vias: Vec<RoutedVia>,
    /// The terminals: layer, point and the pin, when it is one.
    terms: Vec<(u8, Point, Option<u32>)>,
    /// Per terminal its part of the kept metal: terminals of one part are joined outside the
    /// window already, so reaching one of them reaches all.
    groups: Vec<u32>,
    /// Per terminal whether its part holds kept metal.
    kept: Vec<bool>,
    /// The pins with a set of points inside the window, at the points they are at: their access
    /// vias are among the vias it loses.
    access: Vec<(u32, Terminal)>,
    /// The net keeps its metal in the engine until a route of it is written
    /// back (it does not start empty), so its plan rips nothing up front.
    defer: bool,
    /// The engine shapes of the metal it loses (wires and the pieces of vias), sorted.
    lost: Vec<u32>,
    /// Per lost wire its shape, the part of it inside the window and the parts outside (the
    /// pairing `remove_wires`, `inside` and `keep` lose by sorting).
    parts: Vec<(u32, RoutedWire, Vec<RoutedWire>)>,
    /// Per lost via its first shape and the via.
    via_parts: Vec<(u32, RoutedVia)>,
}

/// A net with metal in a clip, before its plan is made: (net, owns a violation, starts empty).
type Wanted = (u32, bool, bool);

/// A clip of an iteration.
#[derive(Clone, Debug)]
pub(super) struct RWin {
    pub(super) lo: (u16, u16),
    pub(super) hi: (u16, u16),
    pub(super) rect: Rect,
    pub(super) colour: u32,
    /// The violations that meet it, by index into the current list: its markers.
    pub(super) viols: Vec<u32>,
}

/// The shape of a wire.
fn wire_shape(kit: &Kit<'_>, w: &RoutedWire, id: u32) -> Shape {
    let l = usize::from(w.layer);
    let hw = kit.layers[l].width / 2;
    Shape {
        layer: kit.layers[l].lib,
        owner: Owner::Net(id),
        rect: Rect {
            lo: Point {
                x: w.a.x.min(w.b.x) - hw,
                y: w.a.y.min(w.b.y) - hw,
            },
            hi: Point {
                x: w.a.x.max(w.b.x) + hw,
                y: w.a.y.max(w.b.y) + hw,
            },
        },
        class: Class::Routed,
        mask: kit.masks.wire(kit.layers[l].lib, w.a, w.b),
    }
}

/// The patches of the corner spacing violations `now` of net `me` (the `patchMetalShape_cornerSpacing`
/// step of the reference router, `drt` `gc/FlexGC_main.cpp`): for a marker between a shape of
/// the net and another shape, a wire from the middle of the net's shape along its layer to one
/// manufacturing grid past the other shape. The two shapes then have a parallel run of one
/// grid, and the plain spacing holds instead of the corner rule. `shapes` is the metal of the
/// net; a patch is a wire of the layer width on the centre line of the shape. A marker with no
/// shape of the net on one side along the layer, or with a zero extent, gets none.
fn corner_patches(
    kit: &Kit<'_>,
    now: &[Violation],
    me: u32,
    shapes: &[Shape],
    have: &[RoutedWire],
) -> Vec<RoutedWire> {
    let grid = kit.tech.grid.max(1);
    let mut out: Vec<RoutedWire> = Vec::new();
    for v in now {
        if v.rule != Rule::CornerSpacing || !v.owners.contains(&Some(Owner::Net(me))) {
            continue;
        }
        let Some(l) = kit.layers.iter().position(|i| i.lib == v.layer) else {
            continue;
        };
        let horizontal = kit.layers[l].horizontal;
        let hw = kit.layers[l].width / 2;
        // The coordinates along the layer and across it.
        let al = |r: Rect| {
            if horizontal {
                (r.lo.x, r.hi.x)
            } else {
                (r.lo.y, r.hi.y)
            }
        };
        let ac = |r: Rect| {
            if horizontal {
                (r.lo.y, r.hi.y)
            } else {
                (r.lo.x, r.hi.x)
            }
        };
        let m = v.rect;
        let (m_lo, m_hi) = al(m);
        if m_lo == m_hi || ac(m).0 == ac(m).1 {
            continue;
        }
        let mut done = false;
        for sh in shapes.iter().filter(|x| {
            x.layer == v.layer
                && x.owner == Owner::Net(me)
                && x.rect.lo.x <= m.hi.x
                && x.rect.hi.x >= m.lo.x
                && x.rect.lo.y <= m.hi.y
                && x.rect.hi.y >= m.lo.y
        }) {
            if done {
                break;
            }
            let (s_lo, s_hi) = al(sh.rect);
            let (c_lo, c_hi) = ac(sh.rect);
            // The shape ends at the marker on one side along the layer; the patch goes past it.
            let (target, from) = if s_hi == m_lo {
                (m_hi + grid - hw, i32::midpoint(s_lo, s_hi))
            } else if s_lo == m_hi {
                (m_lo - grid + hw, i32::midpoint(s_lo, s_hi))
            } else {
                continue;
            };
            let across = i32::midpoint(c_lo, c_hi);
            let pt = |a: i32| {
                if horizontal {
                    Point { x: a, y: across }
                } else {
                    Point { x: across, y: a }
                }
            };
            if (target - from).abs() <= hw {
                continue;
            }
            let w = RoutedWire {
                layer: l as u8,
                a: pt(from),
                b: pt(target),
            };
            if !out.contains(&w) && !have.contains(&w) {
                out.push(w);
            }
            done = true;
        }
    }
    out
}

/// The patches of the adjacent cut violations `now` of net `me` with an `ENCLOSURE` clause: a
/// cut with enough metal past it is left by the rule, so on each side of the clause the wire of
/// the net is taken past the cut, along the layer, by the enclosure. Each cut of the net at a
/// marker gets it, and with `ANYCUT` each within the reach of the rule, since the rule then
/// asks the adjacent cuts too. `METALWIDTH` is not met by widening. The patch is kept only
/// when the parts around it hold no more violations, like a corner patch.
fn enclosure_patches(
    kit: &Kit<'_>,
    input: &DetailedInput,
    now: &[Violation],
    me: u32,
    vias: &[RoutedVia],
    have: &[RoutedWire],
    window: Rect,
) -> Vec<RoutedWire> {
    let mut out: Vec<RoutedWire> = Vec::new();
    for v in now {
        if v.rule != Rule::AdjacentCutSpacing || !v.owners.contains(&Some(Owner::Net(me))) {
            continue;
        }
        let lib = usize::from(v.layer);
        let (below, above) = kit.tech.cut_neighbours(lib);
        for r in kit.tech.adjacent_rules(lib) {
            let Some(e) = r.rule.enclosure else { continue };
            let reach = if e.any_cut {
                kit.tech.adjacent_reach(lib)
            } else {
                0
            };
            let near = grown(v.rect, reach);
            let sides = [(EnclosureSide::Below, below), (EnclosureSide::Above, above)];
            for metal in sides
                .into_iter()
                .filter(|(s, _)| e.side.is_none_or(|x| x == *s))
                .filter_map(|(_, m)| m)
            {
                let Some(l) = kit.layers.iter().position(|i| usize::from(i.lib) == metal) else {
                    continue;
                };
                let info = &kit.layers[l];
                let along = |r: Rect| {
                    if info.horizontal {
                        (r.lo.x, r.hi.x)
                    } else {
                        (r.lo.y, r.hi.y)
                    }
                };
                let across = |r: Rect| {
                    if info.horizontal {
                        (r.lo.y, r.hi.y)
                    } else {
                        (r.lo.x, r.hi.x)
                    }
                };
                for via in vias {
                    let Some(pad) = via_pad(input, via.via, info.lib, via.at) else {
                        continue;
                    };
                    let def = &input.vias[via.via as usize];
                    for p in def.pieces.iter().filter(|p| p.layer == v.layer) {
                        let cut = moved(p.rect, via.at);
                        // A wire on the line of the via holds the cut only when it is as wide.
                        let line = if info.horizontal { via.at.y } else { via.at.x };
                        let (lo, hi) = across(cut);
                        let hw = info.width / 2;
                        if !touches(near, cut) || lo < line - hw || hi > line + hw {
                            continue;
                        }
                        let (c0, c1) = along(cut);
                        let need = (c0 - e.enclosure, c1 + e.enclosure);
                        let Some(w) = wire_past(kit, l, via.at, along(pad), need, along(window))
                        else {
                            continue;
                        };
                        if !out.contains(&w) && !have.contains(&w) {
                            out.push(w);
                        }
                    }
                }
            }
        }
    }
    out
}

/// The shapes of a via, in the order of its pieces.
fn via_shapes(input: &DetailedInput, v: &RoutedVia, id: u32, out: &mut Vec<Shape>) {
    for p in &input.vias[v.via as usize].pieces {
        out.push(Shape {
            layer: p.layer,
            owner: Owner::Net(id),
            rect: moved(p.rect, v.at),
            class: Class::Routed,
            mask: input.masks.pad(p.layer, v.at),
        });
    }
}

fn wire_len(w: &RoutedWire) -> u64 {
    u64::from((w.a.x - w.b.x).unsigned_abs() + (w.a.y - w.b.y).unsigned_abs())
}

/// The layers of the range a via joins: the lower one.
fn via_layer(kit: &Kit<'_>, input: &DetailedInput, v: &RoutedVia) -> Option<usize> {
    let lib = input.vias[v.via as usize].bottom;
    kit.layers.iter().position(|i| i.lib == lib)
}

/// Whether the routed metal of a net has a wire that runs along a stretch of the closed rectangle
/// `r` (a wire that only touches it does not count) or a via with its origin in it: what `plan_of`
/// needs to make a plan.
fn meets(g: &NetGeom, r: Rect) -> bool {
    let inside = |q: Point| q.x >= r.lo.x && q.x <= r.hi.x && q.y >= r.lo.y && q.y <= r.hi.y;
    g.vias.iter().any(|(v, _)| inside(v.at))
        || g.wires.iter().any(|(w, _)| {
            let horizontal = w.a.y == w.b.y;
            let (a0, a1, across) = if horizontal {
                (w.a.x.min(w.b.x), w.a.x.max(w.b.x), w.a.y)
            } else {
                (w.a.y.min(w.b.y), w.a.y.max(w.b.y), w.a.x)
            };
            let (r0, r1, c0, c1) = if horizontal {
                (r.lo.x, r.hi.x, r.lo.y, r.hi.y)
            } else {
                (r.lo.y, r.hi.y, r.lo.x, r.hi.x)
            };
            across >= c0 && across <= c1 && a1 >= r0 && a0 <= r1 && a0.max(r0) != a1.min(r1)
        })
}

/// What net `net` loses and keeps in the closed rectangle `r`; `None` when its routed metal does
/// not meet `r`.
fn plan_of(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &Pins<'_>,
    g: &NetGeom,
    net: u32,
    r: Rect,
) -> Option<RipPlan> {
    plan_of_with(kit, input, pins, g, net, r, &[])
}

/// [`plan_of`] with the pins `open` (their indexes) among its terminals when they lie in `r`:
/// pins the metal does not reach, joined to the metal the plan loses. `None` also when no
/// terminal but the open pins is left.
fn plan_of_with(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &Pins<'_>,
    g: &NetGeom,
    net: u32,
    r: Rect,
    open: &[u32],
) -> Option<RipPlan> {
    if !meets(g, r) {
        return None;
    }
    let mut p = RipPlan {
        net,
        ..RipPlan::default()
    };
    // Points of kept metal on the window boundary: layer and point.
    let mut ends: Vec<(u8, Point)> = Vec::new();
    let held = input.held.of(input.nets[net as usize].id);
    let inside = |q: Point| q.x >= r.lo.x && q.x <= r.hi.x && q.y >= r.lo.y && q.y <= r.hi.y;
    for &(w, id) in &g.wires {
        if held.is_some_and(|h| h.wire(&w)) {
            // Held metal stays whole; its ends in the window join what is lost.
            ends.extend(
                [w.a, w.b]
                    .into_iter()
                    .filter(|&q| inside(q))
                    .map(|q| (w.layer, q)),
            );
            continue;
        }
        let horizontal = w.a.y == w.b.y;
        let (a0, a1, across) = if horizontal {
            (w.a.x.min(w.b.x), w.a.x.max(w.b.x), w.a.y)
        } else {
            (w.a.y.min(w.b.y), w.a.y.max(w.b.y), w.a.x)
        };
        let (r0, r1, c0, c1) = if horizontal {
            (r.lo.x, r.hi.x, r.lo.y, r.hi.y)
        } else {
            (r.lo.y, r.hi.y, r.lo.x, r.hi.x)
        };
        if across < c0 || across > c1 || a1 < r0 || a0 > r1 {
            continue;
        }
        let pt = |v: i32| {
            if horizontal {
                Point { x: v, y: across }
            } else {
                Point { x: across, y: v }
            }
        };
        let (i0, i1) = (a0.max(r0), a1.min(r1));
        if i0 == i1 {
            // It only touches the window: it stays, and the point may join what is lost.
            ends.push((w.layer, pt(i0)));
            continue;
        }
        p.remove_wires.push(id);
        let part = RoutedWire {
            layer: w.layer,
            a: pt(i0),
            b: pt(i1),
        };
        p.inside.push(part);
        let mut outside: Vec<RoutedWire> = Vec::new();
        if a0 < i0 {
            outside.push(RoutedWire {
                layer: w.layer,
                a: pt(a0),
                b: pt(i0),
            });
            ends.push((w.layer, pt(i0)));
        }
        if a1 > i1 {
            outside.push(RoutedWire {
                layer: w.layer,
                a: pt(i1),
                b: pt(a1),
            });
            ends.push((w.layer, pt(i1)));
        }
        p.keep.extend(outside.iter().copied());
        p.parts.push((id, part, outside));
    }
    for &(v, id) in &g.vias {
        if held.is_some_and(|h| h.via(&v)) {
            if inside(v.at)
                && let Some(b) = via_layer(kit, input, &v)
            {
                ends.push((b as u8, v.at));
                ends.push((b as u8 + 1, v.at));
            }
            continue;
        }
        if inside(v.at) {
            p.remove_vias.push(id);
            p.inside_vias.push(v);
            p.via_parts.push((id, v));
        }
    }
    if p.remove_wires.is_empty() && p.remove_vias.is_empty() {
        return None;
    }
    let lost = |l: u8, q: Point| {
        p.inside.iter().any(|w| {
            w.layer == l
                && q.x >= w.a.x.min(w.b.x)
                && q.x <= w.a.x.max(w.b.x)
                && q.y >= w.a.y.min(w.b.y)
                && q.y <= w.a.y.max(w.b.y)
        }) || p.inside_vias.iter().any(|v| {
            v.at == q
                && via_layer(kit, input, v)
                    .is_some_and(|b| b == usize::from(l) || b + 1 == usize::from(l))
        })
    };
    let mut terms: Vec<(u8, Point, Option<u32>)> = Vec::new();
    for (k, t) in pins.terminals(net).iter().enumerate() {
        if inside(t.at) && lost(t.layer, t.at) {
            terms.push((t.layer, t.at, Some(k as u32)));
        }
        if inside(t.at) && pins.has_set(net, k as u32) {
            p.access.push((k as u32, *t));
        }
    }
    for (l, q) in ends {
        if lost(l, q) && !terms.iter().any(|x| x.0 == l && x.1 == q) {
            terms.push((l, q, None));
        }
    }
    if !open.is_empty() {
        let now = pins.terminals(net);
        for &k in open {
            let t = &now[k as usize];
            if inside(t.at) && !terms.iter().any(|x| x.2 == Some(k)) {
                terms.push((t.layer, t.at, Some(k)));
            }
        }
        let is_open = |x: &(u8, Point, Option<u32>)| x.2.is_some_and(|k| open.contains(&k));
        // An open pin here, and something besides the open pins to join it to.
        if !terms.iter().any(is_open) || terms.iter().all(is_open) {
            return None;
        }
    }
    p.remove_wires.sort_unstable();
    p.remove_vias.sort_unstable();
    p.lost = p.remove_wires.clone();
    for &(v, id) in &g.vias {
        if p.remove_vias.binary_search(&id).is_ok() {
            p.lost
                .extend(id..id + input.vias[v.via as usize].pieces.len() as u32);
        }
    }
    p.lost.sort_unstable();
    (p.groups, p.kept) = parts_and_metal(kit, input, g, &p, &terms);
    p.terms = terms;
    Some(p)
}

/// What net `net` loses and keeps in the closed rectangle `r`, as one plan per connected
/// component of the metal it loses (`plan_of` for the whole net, split): the reference makes a
/// sub-net of the net for each component of its route inside a clip, with the points where the
/// metal leaves the clip as fixed terminals, and routes each sub-net on its own, so the
/// terminals of a plan are those of one component and all of them are joined inside the clip.
/// Empty when the routed metal of the net does not meet `r`.
fn plans_of(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &Pins<'_>,
    g: &NetGeom,
    net: u32,
    r: Rect,
) -> Vec<RipPlan> {
    let Some(p) = plan_of(kit, input, pins, g, net, r) else {
        return Vec::new();
    };
    split_plan(kit, input, &p)
}

/// The plan `p` of a net split into the plans of the components of the metal it loses: two pieces
/// of metal are of one component when they touch on a layer, and a via joins its two layers.
fn split_plan(kit: &Kit<'_>, input: &DetailedInput, p: &RipPlan) -> Vec<RipPlan> {
    let seg = |l: u8, a: Point, b: Point| -> (u8, Rect) {
        (
            l,
            Rect {
                lo: Point {
                    x: a.x.min(b.x),
                    y: a.y.min(b.y),
                },
                hi: Point {
                    x: a.x.max(b.x),
                    y: a.y.max(b.y),
                },
            },
        )
    };
    let nw = p.parts.len();
    // Items: the wires, then two per via (its layers).
    let mut items: Vec<(u8, Rect)> = p
        .parts
        .iter()
        .map(|x| seg(x.1.layer, x.1.a, x.1.b))
        .collect();
    for (_, v) in &p.via_parts {
        let b = via_layer(kit, input, v).unwrap_or(0) as u8;
        items.push(seg(b, v.at, v.at));
        items.push(seg(b + 1, v.at, v.at));
    }
    let mut parent: Dsu<usize> = Dsu::new(items.len());
    for k in 0..p.via_parts.len() {
        parent.union(nw + 2 * k, nw + 2 * k + 1);
    }
    for a in 0..items.len() {
        for b in a + 1..items.len() {
            if items[a].0 == items[b].0 && touches(items[a].1, items[b].1) {
                parent.union(a, b);
            }
        }
    }
    let comp: Vec<usize> = (0..items.len()).map(|k| parent.find(k)).collect();
    let mut roots: Vec<usize> = comp.clone();
    roots.sort_unstable();
    roots.dedup();
    let of_root = |r: usize| roots.binary_search(&r).unwrap_or(0);
    // The component of a point on a layer: that of an item that holds it.
    let component_at = |l: u8, q: Point| -> Option<usize> {
        items
            .iter()
            .position(|&(il, r)| il == l && touches(r, Rect { lo: q, hi: q }))
            .map(|k| of_root(comp[k]))
    };
    let mut out: Vec<RipPlan> = roots
        .iter()
        .map(|_| RipPlan {
            net: p.net,
            empty: p.empty,
            defer: p.defer,
            ..RipPlan::default()
        })
        .collect();
    for (k, (id, w, outside)) in p.parts.iter().enumerate() {
        let q = &mut out[of_root(comp[k])];
        q.remove_wires.push(*id);
        q.inside.push(*w);
        q.keep.extend(outside.iter().copied());
        q.parts.push((*id, *w, outside.clone()));
        q.lost.push(*id);
    }
    for (k, (id, v)) in p.via_parts.iter().enumerate() {
        let q = &mut out[of_root(comp[nw + 2 * k])];
        q.remove_vias.push(*id);
        q.inside_vias.push(*v);
        q.via_parts.push((*id, *v));
        let n = input.vias[v.via as usize].pieces.len() as u32;
        q.lost.extend(*id..*id + n);
    }
    for (k, &t) in p.terms.iter().enumerate() {
        if let Some(c) = component_at(t.0, t.1) {
            out[c].terms.push(t);
            out[c].kept.push(p.kept[k]);
        }
    }
    for (pin, t) in &p.access {
        let c = p
            .via_parts
            .iter()
            .position(|(_, v)| v.at == t.at && Some(v.via) == t.via)
            .map(|k| of_root(comp[nw + 2 * k]))
            .or_else(|| {
                p.terms
                    .iter()
                    .find(|x| x.2 == Some(*pin))
                    .and_then(|x| component_at(x.0, x.1))
            });
        if let Some(c) = c {
            out[c].access.push((*pin, *t));
        }
    }
    for q in &mut out {
        q.remove_wires.sort_unstable();
        q.remove_vias.sort_unstable();
        q.lost.sort_unstable();
        // Every terminal of a component is joined inside the clip: each is a part of its own.
        q.groups = (0..q.terms.len() as u32).collect();
    }
    out
}

/// The plans of net `net` in the clip `w` in row 0 (`initdr::sub_nets`): one per part of its
/// guide in the clip, every one starting empty, its terminals the pins in the part and the points
/// of the clip edge. The access vias of its pins with a set that are in the store are the metal
/// it loses (they come back with the route).
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of one net in one clip"
)]
fn row0_plans(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &Pins<'_>,
    guides: &[NetGuide],
    edge: &[(u32, u8, Point)],
    g: &NetGeom,
    net: u32,
    w: &RWin,
) -> Vec<RipPlan> {
    let terminals = pins.terminals(net);
    if terminals.len() < 2 {
        return Vec::new();
    }
    // The points of the clip edge of this net: the slice of the sorted list.
    let (a, b) = (
        edge.partition_point(|e| e.0 < net),
        edge.partition_point(|e| e.0 <= net),
    );
    let only = &input.nets[net as usize].via_only;
    let points: Vec<(u8, Point)> = edge[a..b]
        .iter()
        .map(|e| edge_point(kit, input, only, e.1, e.2))
        .collect();
    let n = initdr::NetIn {
        guide: &guides[net as usize],
        terminals,
        edge: &points,
    };
    let subs = initdr::sub_nets(kit, &n, w);
    subs.into_iter()
        .map(|s| {
            let mut p = RipPlan {
                net,
                empty: true,
                groups: (0..s.terms.len() as u32).collect(),
                kept: vec![false; s.terms.len()],
                ..RipPlan::default()
            };
            for &(_, _, pin) in &s.terms {
                let Some(pin) = pin else { continue };
                if !pins.has_set(net, pin) {
                    continue;
                }
                let t = terminals[pin as usize];
                p.access.push((pin, t));
                if let Some(&(v, id)) = g
                    .vias
                    .iter()
                    .find(|(v, _)| v.at == t.at && Some(v.via) == t.via)
                    && !p.remove_vias.contains(&id)
                {
                    p.remove_vias.push(id);
                    p.inside_vias.push(v);
                    p.via_parts.push((id, v));
                    let n = input.vias[v.via as usize].pieces.len() as u32;
                    p.lost.extend(id..id + n);
                }
            }
            p.remove_vias.sort_unstable();
            p.lost.sort_unstable();
            p.terms = s.terms;
            p
        })
        .collect()
}

/// The plan of net `net` that keeps its metal and has the pins `open` in the clip `w`: the metal
/// it has in the clip is routed again from the pins and the points where it leaves the clip, the
/// open pins among them; `None` when the clip holds none of its metal or no open pin.
fn local_plan(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &Pins<'_>,
    g: &NetGeom,
    net: u32,
    w: &RWin,
    open: &[u32],
) -> Option<RipPlan> {
    let mut p = plan_of_with(kit, input, pins, g, net, w.rect, open)?;
    p.empty = true;
    Some(p)
}

/// The plan that takes the metal of net `net` (`g`) off for a new start: every wire and every via
/// but the access vias (`access`) and the held metal `held`, which a net keeps whatever happens
/// to the rest of it.
fn reset_plan(
    net: u32,
    g: &NetGeom,
    held: Option<&crate::detailed::held::HeldNet>,
    access: impl Fn(&RoutedVia) -> bool,
) -> RipPlan {
    RipPlan {
        net,
        empty: true,
        remove_wires: g
            .wires
            .iter()
            .filter(|w| !held.is_some_and(|h| h.wire(&w.0)))
            .map(|w| w.1)
            .collect(),
        remove_vias: g
            .vias
            .iter()
            .filter(|v| !access(&v.0))
            .filter(|v| !held.is_some_and(|h| h.via(&v.0)))
            .map(|v| v.1)
            .collect(),
        ..RipPlan::default()
    }
}

/// The part of the kept metal of a net each terminal touches: a union of the kept wires (centre
/// lines that meet on a layer) and vias (a point on two layers), the parts outside the window
/// included. A terminal that touches none is a part of its own. Centre lines that meet are
/// joined metal, so terminals of one part are joined; the other way round it may split a part
/// whose metal only touches by its width, which costs a loop at most.
#[cfg(test)]
fn groups_of(
    kit: &Kit<'_>,
    input: &DetailedInput,
    g: &NetGeom,
    p: &RipPlan,
    terms: &[(u8, Point, Option<u32>)],
) -> Vec<u32> {
    parts_and_metal(kit, input, g, p, terms).0
}

/// `groups_of` and, per terminal, whether its part holds an item of the kept metal (a kept
/// wire or via, also one that only touches the window or ends at the terminal itself).
fn parts_and_metal(
    kit: &Kit<'_>,
    input: &DetailedInput,
    g: &NetGeom,
    p: &RipPlan,
    terms: &[(u8, Point, Option<u32>)],
) -> (Vec<u32>, Vec<bool>) {
    let seg = |l: u8, a: Point, b: Point| {
        (
            l,
            Rect {
                lo: Point {
                    x: a.x.min(b.x),
                    y: a.y.min(b.y),
                },
                hi: Point {
                    x: a.x.max(b.x),
                    y: a.y.max(b.y),
                },
            },
        )
    };
    let mut items: Vec<(u8, Rect)> = Vec::new();
    let mut joins: Vec<(u32, u32)> = Vec::new();
    for &(w, id) in &g.wires {
        if p.remove_wires.binary_search(&id).is_err() {
            items.push(seg(w.layer, w.a, w.b));
        }
    }
    for w in &p.keep {
        items.push(seg(w.layer, w.a, w.b));
    }
    for &(v, id) in &g.vias {
        if p.remove_vias.binary_search(&id).is_ok() {
            continue;
        }
        if let Some(b) = via_layer(kit, input, &v) {
            let k = items.len() as u32;
            items.push(seg(b as u8, v.at, v.at));
            items.push(seg(b as u8 + 1, v.at, v.at));
            joins.push((k, k + 1));
        }
    }
    let t0 = items.len();
    for &(l, at, _) in terms {
        items.push(seg(l, at, at));
    }
    let mut parent: Dsu = Dsu::new(items.len());
    for (a, b) in joins {
        parent.union(a, b);
    }
    // Items that touch share a point, so they share the cell of the point: a grid of about as
    // many cells as items, each item listed in the cells of its extent (a line: one row of
    // cells), and only the items of one cell are compared, so a long wire is compared with the
    // items near it and not with every item that lies in its range along x. The roots are the
    // least item of a part, so the order of the unions does not matter.
    let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    if items.is_empty() {
        return (Vec::new(), Vec::new());
    }
    for (_, r) in &items {
        x0 = x0.min(i64::from(r.lo.x));
        y0 = y0.min(i64::from(r.lo.y));
        x1 = x1.max(i64::from(r.hi.x));
        y1 = y1.max(i64::from(r.hi.y));
    }
    let cells_per_axis = (items.len() as f64).sqrt().ceil().max(1.0) as i64;
    let cell_len = ((x1 - x0).max(y1 - y0) / cells_per_axis + 1).max(1);
    // (layer, cell column, cell row, low x, item)
    let mut listed: Vec<(u8, i64, i64, i32, u32)> = Vec::with_capacity(items.len() * 2);
    for (i, (l, r)) in items.iter().enumerate() {
        for cy in (i64::from(r.lo.y) - y0) / cell_len..=(i64::from(r.hi.y) - y0) / cell_len {
            for cx in (i64::from(r.lo.x) - x0) / cell_len..=(i64::from(r.hi.x) - x0) / cell_len {
                listed.push((*l, cx, cy, r.lo.x, i as u32));
            }
        }
    }
    listed.sort_unstable();
    let mut s = 0;
    while s < listed.len() {
        let key = (listed[s].0, listed[s].1, listed[s].2);
        let e = s + listed[s..]
            .iter()
            .take_while(|x| (x.0, x.1, x.2) == key)
            .count();
        for a in s..e {
            let (i, ri) = (listed[a].4, items[listed[a].4 as usize].1);
            for b in &listed[a + 1..e] {
                let rj = items[b.4 as usize].1;
                if rj.lo.x > ri.hi.x {
                    break;
                }
                if touches(ri, rj) {
                    parent.union(i, b.4);
                }
            }
        }
        s = e;
    }
    let mut metal: Vec<u32> = (0..t0).map(|k| parent.find(k as u32)).collect();
    metal.sort_unstable();
    let roots: Vec<u32> = (t0..items.len()).map(|k| parent.find(k as u32)).collect();
    let kept = roots
        .iter()
        .map(|r| metal.binary_search(r).is_ok())
        .collect();
    (roots, kept)
}

/// The colour of clip `i` of a grid of `rows` clips per column (the clips come by columns): two
/// bits, the parity of its column and of its row. Two clips of one colour are at least a clip
/// apart in a direction.
fn parity(i: usize, rows: usize) -> u32 {
    (((i / rows) % 2) * 2 + (i % rows) % 2) as u32
}

/// The clips of the iteration of `row` (`strategy::clips`), in key order (row, then column of the
/// first `GCell`). A clip is in the list when a violation lies within `strategy::DRC_SAFE_DIST` of
/// it, or with `every` (the first iteration: the reference routes a clip without violations
/// there too); its violations are those that meet its rectangle. `markers` holds one marker per
/// violation, in the order of `viols`. In parallel over the clips; each costs the markers of its
/// `GCell`s.
fn clip_windows(
    kit: &Kit<'_>,
    row: &Row,
    viols: &[Violation],
    markers: &MarkerIndex,
    every: bool,
) -> Vec<RWin> {
    let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
    let list = strategy::clips(row, nx, ny);
    // The clips come by columns; the colour is the parity of the column and of the row of the
    // clip, as the batches of the reference are.
    let nrows = list
        .first()
        .map_or(1, |f| list.iter().take_while(|c| c.0.0 == f.0.0).count());
    let made: Vec<Option<RWin>> = craft_kernel::map_range(list.len(), |i| {
        let ((x0, y0), (x1, y1)) = list[i];
        let rect = Rect {
            lo: Point {
                x: kit.xs[x0],
                y: kit.ys[y0],
            },
            hi: Point {
                x: kit.xs[x1 + 1],
                y: kit.ys[y1 + 1],
            },
        };
        let reach = grown(rect, strategy::DRC_SAFE_DIST);
        let (lo, hi) = (
            (cell_of(kit.xs, reach.lo.x), cell_of(kit.ys, reach.lo.y)),
            (cell_of(kit.xs, reach.hi.x), cell_of(kit.ys, reach.hi.y)),
        );
        let seen = markers.of(nx, lo, hi);
        let near = seen
            .iter()
            .any(|&m| strategy::near(rect, viols[m as usize].rect));
        if !near && !every {
            return None;
        }
        let meet: Vec<u32> = seen
            .into_iter()
            .filter(|&m| touches(rect, viols[m as usize].rect))
            .collect();
        Some(RWin {
            lo: (x0 as u16, y0 as u16),
            hi: (x1 as u16, y1 as u16),
            rect,
            colour: parity(i, nrows),
            viols: meet,
        })
    });
    let mut out: Vec<RWin> = made.into_iter().flatten().collect();
    out.sort_by_key(|w| (w.lo.1, w.lo.0));
    out
}

/// The boxes of the route of the nets `nets` (their indexes) that left their guide around the
/// violation `v` (`getOffGuideWorkerBoxes` of the reference): the box of each wire whose metal (the
/// centre line grown by half the width) meets the violation on its layer, of each wire that ends at
/// a via with a pad or a cut on the layer of the violation that meets it. A box is the `GCell`s of
/// the wire with one more at each end along it (`flows::segment_box`).
fn off_guide_boxes(
    kit: &Kit<'_>,
    input: &DetailedInput,
    store: &[NetGeom],
    nets: &[u32],
    v: &Violation,
) -> Vec<Rect> {
    let mut out = Vec::new();
    let layer = kit.layers.iter().position(|l| l.lib == v.layer);
    for &n in nets {
        let g = &store[n as usize];
        let wire_box =
            |w: &RoutedWire| flows::segment_box(kit.xs, kit.ys, w.a, w.b, w.a.x == w.b.x);
        for (w, _) in &g.wires {
            if layer == Some(usize::from(w.layer)) && metal_meets(kit, w, v.rect) {
                out.push(wire_box(w));
            }
        }
        for (via, _) in &g.vias {
            let mut shapes = Vec::new();
            via_shapes(input, via, input.nets[n as usize].id, &mut shapes);
            if shapes
                .iter()
                .any(|s| s.layer == v.layer && touches(s.rect, v.rect))
            {
                for (w, _) in &g.wires {
                    if w.a == via.at || w.b == via.at {
                        out.push(wire_box(w));
                    }
                }
            }
        }
    }
    out
}

/// The clips of the guides flow or of the stubborn flow (`flows`): the clips, per clip the number
/// of its worker (the clips of one worker run on the same state and the one with the fewest
/// violations is kept), its row (the stubborn flow changes the costs), and the number of colours
/// (batches of workers that keep their distance).
#[allow(clippy::too_many_arguments, reason = "the state of one iteration")]
fn small_flow_windows(
    kit: &Kit<'_>,
    input: &DetailedInput,
    guides: &[NetGuide],
    store: &[NetGeom],
    row: &Row,
    flow: Flow,
    viols: &[Violation],
    markers: &MarkerIndex,
    index_of: &impl Fn(u32) -> Option<u32>,
) -> (Vec<RWin>, Vec<usize>, Vec<Row>, u32) {
    let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
    let owners_of = |v: &Violation| -> Vec<u32> {
        let mut o: Vec<u32> = v
            .owners
            .into_iter()
            .flatten()
            .filter_map(|o| match o {
                Owner::Net(id) => index_of(id),
                _ => None,
            })
            .collect();
        o.dedup();
        o
    };
    let has_guide = |n: u32| !guides[n as usize].wires.is_empty();
    // The clips of each worker, with the row each runs.
    let mut sets: Vec<Vec<(Rect, Row)>> = Vec::new();
    if flow == Flow::Guides {
        let gm: Vec<GuideMarker> = viols
            .iter()
            .map(|v| GuideMarker {
                rect: v.rect,
                guides: owners_of(v)
                    .into_iter()
                    .filter(|&n| has_guide(n))
                    .map(|n| {
                        guides[n as usize]
                            .wires
                            .iter()
                            .map(|w| {
                                flows::guide_rect(
                                    kit.xs,
                                    kit.ys,
                                    kit.layers[usize::from(w.0)].horizontal,
                                    *w,
                                )
                            })
                            .collect()
                    })
                    .collect(),
            })
            .collect();
        let off_guide = |i: usize| -> Vec<Rect> {
            let nets: Vec<u32> = owners_of(&viols[i])
                .into_iter()
                .filter(|&n| has_guide(n))
                .collect();
            off_guide_boxes(kit, input, store, &nets, &viols[i])
        };
        let boxes = flows::merge_same_direction(flows::guide_boxes(&gm, off_guide));
        sets = boxes.into_iter().map(|r| vec![(r, *row)]).collect();
    } else {
        let cell = |r: Rect| GBox {
            x0: i32::from(cell_of(kit.xs, r.lo.x)),
            y0: i32::from(cell_of(kit.ys, r.lo.y)),
            x1: i32::from(cell_of(kit.xs, r.hi.x)),
            y1: i32::from(cell_of(kit.ys, r.hi.y)),
        };
        let boxes: Vec<GBox> = viols.iter().map(|v| cell(v.rect)).collect();
        let clusters = flows::merge_markers(&boxes);
        for set in flows::expand_markers(&clusters) {
            let mut w: Vec<(Rect, Row)> = Vec::new();
            for b in set {
                if b.x0 as usize >= nx || b.y0 as usize >= ny {
                    continue;
                }
                let (x1, y1) = ((b.x1 as usize).min(nx - 1), (b.y1 as usize).min(ny - 1));
                let rect = Rect {
                    lo: Point {
                        x: kit.xs[b.x0 as usize],
                        y: kit.ys[b.y0 as usize],
                    },
                    hi: Point {
                        x: kit.xs[x1 + 1],
                        y: kit.ys[y1 + 1],
                    },
                };
                for (d, m) in flows::COST_FACTORS {
                    w.push((
                        rect,
                        Row {
                            drc_cost: d.of(row.drc_cost),
                            marker_cost: m.of(row.marker_cost),
                            ..*row
                        },
                    ));
                }
            }
            sets.push(w);
        }
    }
    let rects: Vec<Vec<Rect>> = sets
        .iter()
        .map(|s| s.iter().map(|x| x.0).collect())
        .collect();
    let batches = flows::worker_batches(&rects, flows::BATCH_DISTANCE);
    let (mut wins, mut ids, mut rows) = (Vec::new(), Vec::new(), Vec::new());
    for (colour, batch) in batches.iter().enumerate() {
        for &id in batch {
            for &(rect, r) in &sets[id] {
                let lo = (cell_of(kit.xs, rect.lo.x), cell_of(kit.ys, rect.lo.y));
                let hi = (
                    cell_of(kit.xs, rect.hi.x - 1).max(lo.0),
                    cell_of(kit.ys, rect.hi.y - 1).max(lo.1),
                );
                let seen = markers.of(nx, lo, hi);
                wins.push(RWin {
                    lo,
                    hi,
                    rect,
                    colour: colour as u32,
                    viols: seen
                        .into_iter()
                        .filter(|&m| touches(rect, viols[m as usize].rect))
                        .collect(),
                });
                ids.push(id);
                rows.push(r);
            }
        }
    }
    (wins, ids, rows, batches.len() as u32)
}

/// Whether the metal of `w` (its centre line grown by half the width of its layer) meets the
/// rectangle `r` (edges count).
fn metal_meets(kit: &Kit<'_>, w: &RoutedWire, r: Rect) -> bool {
    touches(
        grown(line_of(w), kit.layers[usize::from(w.layer)].width / 2),
        r,
    )
}

/// The crossings of the edges of `rect` by the wires of `g` along their layers, and the tracks per
/// layer across the wires that the clip holds (`flows::congested`).
fn crossings_of(kit: &Kit<'_>, g: &NetGeom, net: u32, rect: Rect, out: &mut Vec<Crossing>) {
    for (w, _) in &g.wires {
        let l = usize::from(w.layer);
        let horizontal = w.a.y == w.b.y;
        if kit.layers[l].horizontal != horizontal {
            continue;
        }
        let (a0, a1, across, lo, hi, c0, c1) = if horizontal {
            (
                w.a.x.min(w.b.x),
                w.a.x.max(w.b.x),
                w.a.y,
                rect.lo.x,
                rect.hi.x,
                rect.lo.y,
                rect.hi.y,
            )
        } else {
            (
                w.a.y.min(w.b.y),
                w.a.y.max(w.b.y),
                w.a.x,
                rect.lo.y,
                rect.hi.y,
                rect.lo.x,
                rect.hi.x,
            )
        };
        if a0 == a1 || across < c0 || across > c1 {
            continue;
        }
        if a0 <= lo && lo <= a1 {
            out.push(Crossing {
                net,
                layer: l,
                high: false,
            });
        }
        if a0 <= hi && hi <= a1 {
            out.push(Crossing {
                net,
                layer: l,
                high: true,
            });
        }
    }
}

/// True when access via `via` starts on a layer below the range.
fn via_below(kit: &Kit<'_>, input: &DetailedInput, via: Option<u32>) -> bool {
    via.and_then(|v| input.vias.get(v as usize))
        .is_some_and(|v| kit.layers.iter().all(|x| x.lib != v.bottom))
}

/// The routing layers of the technology under the lowest layer of the range: the reference counts
/// the layers of its grid from the lowest routing layer of the technology.
fn routing_below(kit: &Kit<'_>) -> usize {
    let first = kit.layers.first().map_or(0, |l| usize::from(l.lib));
    kit.tech
        .layers
        .iter()
        .take(first)
        .filter(|t| t.kind == LayerKind::Routing)
        .count()
}

/// The tracks a clip holds across the wires of each layer: its extent across the wires over the
/// track spacing, rounded down; `None` for a layer with fewer than two tracks.
fn tracks_in(kit: &Kit<'_>, rect: Rect) -> Vec<Option<u32>> {
    kit.layers
        .iter()
        .map(|i| {
            let pitch = i.tracks.windows(2).map(|t| t[1] - t[0]).find(|&d| d > 0)?;
            let span = if i.horizontal {
                rect.hi.y - rect.lo.y
            } else {
                rect.hi.x - rect.lo.x
            };
            Some((span / pitch).max(0) as u32)
        })
        .collect()
}

/// The prices of the searches of a clip of `row`. The first-pass prices stay for what the table
/// has no column for (a via, the wrong-way factor); the price
/// of a conflict with the metal of a net is the row's cost, whatever the rule (`ggDRCCost_` of
/// the reference: one cost for a short and a spacing), and the factor of a conflict with a shape
/// that is no net is the ratio of the two costs of the row (`ggFixedShapeCost_`).
pub(super) fn prices_of(o: &DetailedOptions, row: &Row) -> Prices {
    let mut p = Prices::of(o);
    p.short = u64::from(row.drc_cost) * UNIT;
    p.space = p.short;
    p.fixed = u64::from(row.fixed_cost) * FIXED_ONE / u64::from(row.drc_cost.max(1));
    // The cost form of the reference: a step costs its length times one plus the costs of the
    // flags it meets, and a via the length of four pitches (`VIACOST`).
    p.per_length = true;
    p.drc = u64::from(row.drc_cost);
    p.marker = u64::from(row.marker_cost);
    p.fixed_mult = u64::from(row.fixed_cost);
    p.via = VIA_PITCHES * UNIT;
    // A step against the direction of a layer and a step along a line that is no track cost
    // their length times one plus the grid cost, three times a step along a track, and a
    // conflict with the metal of a net costs one plus `drc_cost` (9 in row 3), so a jog is a
    // third of a short for its length. The wrong-way factor only switches the steps on.
    if o.wrong_way_factor > 0 {
        p.across = 1 + GRID_COST;
        p.off_track = 1 + GRID_COST;
    }
    // Only the first rows keep to the guides; the later ones search the whole graph freely.
    if !row.follow_guide {
        p.outside = 0;
    }
    // A via is as long as `VIA_PITCHES` pitches, and pays the guide factor of that length like a
    // step does: in the rows that keep to the guides one more via price, in the others none.
    p.off_guide_via = p.via * p.outside;
    p
}

/// A marker: library layer and rectangle.
pub(super) type Marker = (u16, Rect);

/// The markers of a violation for the objects of a clip: its layer, and for a violation between
/// two cut layers the lower one too, so that the via of either cut carries it.
fn markers_of(tech: &sc_drc::Tech, v: &Violation) -> impl Iterator<Item = Marker> {
    let below = (v.rule == Rule::CutLayerSpacing)
        .then(|| tech.cut_partners(usize::from(v.layer))[0])
        .flatten()
        .and_then(|l| u16::try_from(l).ok());
    std::iter::once((v.layer, v.rect)).chain(below.map(|l| (l, v.rect)))
}

/// The markers of `wins`' windows from the merged list, binned by `GCell`: only the `GCell`s
/// that hold a marker take space.
struct MarkerIndex {
    /// (`GCell` number, marker), sorted.
    cells: Vec<(u64, u32)>,
}

impl MarkerIndex {
    fn new(kit: &Kit<'_>, markers: &[Marker]) -> MarkerIndex {
        let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
        let cells = |r: Rect| {
            (
                usize::from(cell_of(kit.xs, r.lo.x)),
                usize::from(cell_of(kit.xs, r.hi.x)).min(nx - 1),
                usize::from(cell_of(kit.ys, r.lo.y)),
                usize::from(cell_of(kit.ys, r.hi.y)).min(ny - 1),
            )
        };
        let mut pairs: Vec<(u64, u32)> = Vec::new();
        for (k, m) in markers.iter().enumerate() {
            let (x0, x1, y0, y1) = cells(m.1);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    pairs.push(((y * nx + x) as u64, k as u32));
                }
            }
        }
        craft_kernel::sort_by_key(&mut pairs, |p| *p);
        MarkerIndex { cells: pairs }
    }

    /// The markers that meet the `GCell`s `lo..=hi`, by index, sorted.
    fn of(&self, nx: usize, lo: (u16, u16), hi: (u16, u16)) -> Vec<u32> {
        let mut out = Vec::new();
        for y in usize::from(lo.1)..=usize::from(hi.1) {
            let (a, b) = (
                (y * nx + usize::from(lo.0)) as u64,
                (y * nx + usize::from(hi.0)) as u64,
            );
            let s = self.cells.partition_point(|p| p.0 < a);
            let e = self.cells.partition_point(|p| p.0 <= b);
            out.extend(self.cells[s..e].iter().map(|p| p.1));
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// What a marker adds to the count of a step or via site under it, and the most a count holds
/// (`addToByte` of the reference).
const MARKER_STEP: u32 = 10;
const MARKER_MAX: u32 = 255;

/// Raises count `i` of array `kind` of `e` (see [`Extra::on`]) by a marker, listing it when it was
/// zero.
fn bump(e: &mut Extra, kind: u32, i: usize) {
    let v = match kind {
        0 => &mut e.wire[i],
        1 => &mut e.via[i],
        k => &mut e.across[k as usize - 2][i],
    };
    if *v == 0 {
        e.on.push((kind, i as u32));
    }
    *v = (*v + MARKER_STEP).min(MARKER_MAX);
}

/// The marker counts of a graph, all zero.
fn zero_extra(g: &WindowGraph) -> Extra {
    let nodes = g.n_nodes as usize;
    Extra {
        wire: vec![0; nodes],
        // The via sites of the grid, then the access vias of the pin nodes.
        via: vec![0; g.total_nodes()],
        across: g.marks.ww.iter().map(|m| vec![0; m.short.len()]).collect(),
        on: Vec::new(),
    }
}

/// The wires and vias of the members of a clip binned by the cells of a coarse grid over the
/// route box, so a marker meets the objects near it and not every object of the clip. It only
/// narrows the objects a marker tests: the test of each is the exact one.
struct ObjectIndex {
    /// The box and its cell side.
    lo: Point,
    side: i32,
    /// Cells per row and column.
    n: usize,
    /// Per cell the objects (net, is a via, index in its list), in the order of `mark_objects`.
    cells: Vec<Vec<(usize, bool, usize)>>,
    /// Every object, for a single marker (no index is built).
    all: Vec<(usize, bool, usize)>,
}

impl ObjectIndex {
    /// The cells per side.
    const CELLS: i32 = 16;

    fn new(
        kit: &Kit<'_>,
        input: &DetailedInput,
        ids: &[u32],
        metal: &[Metal],
        area: Rect,
        binned: bool,
    ) -> ObjectIndex {
        let mut all = Vec::new();
        for (m, (wires, vias)) in metal.iter().enumerate() {
            all.extend((0..wires.len()).map(|k| (m, false, k)));
            all.extend((0..vias.len()).map(|k| (m, true, k)));
        }
        let extent = (area.hi.x - area.lo.x).max(area.hi.y - area.lo.y).max(1);
        let side = (extent / ObjectIndex::CELLS + 1).max(1);
        let n = (extent / side + 1) as usize;
        let mut ix = ObjectIndex {
            lo: area.lo,
            side,
            n,
            cells: Vec::new(),
            all,
        };
        if !binned {
            return ix;
        }
        ix.cells = vec![Vec::new(); n * n];
        let at = |p: Point| touches(area, Rect { lo: p, hi: p });
        let mut shapes = Vec::new();
        for (m, (wires, vias)) in metal.iter().enumerate() {
            for (k, w) in wires.iter().enumerate() {
                if !at(w.a) || !at(w.b) {
                    continue;
                }
                let hw = kit.layers[usize::from(w.layer)].width / 2;
                ix.put(grown(line_of(w), hw), (m, false, k));
            }
            for (k, v) in vias.iter().enumerate() {
                if !at(v.at) {
                    continue;
                }
                shapes.clear();
                via_shapes(input, v, ids[m], &mut shapes);
                if let Some(b) = hull(shapes.iter().map(|s| s.rect), 0) {
                    ix.put(b, (m, true, k));
                }
            }
        }
        ix
    }

    fn span(&self, r: Rect) -> (usize, usize, usize, usize) {
        let c = |v: i32, lo: i32| (((v - lo).max(0) / self.side) as usize).min(self.n - 1);
        (
            c(r.lo.x, self.lo.x),
            c(r.hi.x, self.lo.x),
            c(r.lo.y, self.lo.y),
            c(r.hi.y, self.lo.y),
        )
    }

    fn put(&mut self, r: Rect, o: (usize, bool, usize)) {
        let (x0, x1, y0, y1) = self.span(r);
        for y in y0..=y1 {
            for x in x0..=x1 {
                self.cells[y * self.n + x].push(o);
            }
        }
    }

    /// The objects that may meet `r`, in the order of the nets, wires before vias, then the lists.
    fn of(&self, r: Rect, out: &mut Vec<(usize, bool, usize)>) {
        out.clear();
        if self.cells.is_empty() {
            out.extend_from_slice(&self.all);
            return;
        }
        let (x0, x1, y0, y1) = self.span(r);
        for y in y0..=y1 {
            for x in x0..=x1 {
                out.extend_from_slice(&self.cells[y * self.n + x]);
            }
        }
        out.sort_unstable();
        out.dedup();
    }
}

/// The metal of the members of a clip: wires and vias.
type Metal = (Vec<RoutedWire>, Vec<RoutedVia>);

/// Raises the counts of `e` for the markers `ms` as the reference does (`initMazeCost_marker_route_
/// queue_addHistoryCost`): the route objects of the clip under a marker carry it, not the place of
/// the marker. A wire that meets the marker (its shape does) raises the step counts of the grid
/// points of its line within the marker grown by the width of the wire (grown again, up to four
/// times, until two grid points are in it); a via that meets it raises the count of its site, one
/// via per net per marker and none where a count is already above zero. A wrong-way wire raises
/// the count of its steps in the same way, whatever its direction. Objects with an end outside
/// `area` (the route box of the clip) carry nothing.
#[allow(
    clippy::too_many_arguments,
    reason = "the graph, the markers and the metal of one clip"
)]
fn mark_objects(
    kit: &Kit<'_>,
    input: &DetailedInput,
    g: &WindowGraph,
    e: &mut Extra,
    ms: &[(u16, Rect)],
    metal: &[Metal],
    ids: &[u32],
    area: Rect,
) {
    let at = |p: Point| touches(area, Rect { lo: p, hi: p });
    let index = ObjectIndex::new(kit, input, ids, metal, area, ms.len() > 2);
    let mut cands: Vec<(usize, bool, usize)> = Vec::new();
    for &(lib, r) in ms {
        let mut by_net: Vec<usize> = Vec::new();
        index.of(r, &mut cands);
        for &(m, is_via, k) in &cands {
            let (wires, vias) = (&metal[m].0, &metal[m].1);
            #[allow(
                clippy::if_not_else,
                reason = "the wire test stays first, as the order of the objects"
            )]
            if !is_via {
                let w = &wires[k];
                let l = usize::from(w.layer);
                let info = &kit.layers[l];
                if info.lib != lib || !at(w.a) || !at(w.b) {
                    continue;
                }
                let hw = info.width / 2;
                if !touches(grown(line_of(w), hw), r) {
                    continue;
                }
                let along = |p: Point| if info.horizontal { p.x } else { p.y };
                let across = |p: Point| if info.horizontal { p.y } else { p.x };
                if across(w.a) != across(w.b) {
                    // A wire against the direction of the layer: its wrong-way steps carry the
                    // marker, as the reference marks the grid points of any path segment.
                    let grid = &g.grids[l];
                    if along(w.a) != along(w.b) || grid.ww.is_empty() {
                        continue;
                    }
                    let Ok(c) = grid.coords.binary_search(&along(w.a)) else {
                        continue;
                    };
                    let k = grid.ww_at[c];
                    if k == super::graph::NONE {
                        continue;
                    }
                    let (lo, hi) = (across(w.a).min(across(w.b)), across(w.a).max(across(w.b)));
                    let range = |bloat: Rect| {
                        let (b0, b1) = if info.horizontal {
                            (bloat.lo.y, bloat.hi.y)
                        } else {
                            (bloat.lo.x, bloat.hi.x)
                        };
                        let (x0, x1) = (lo.max(b0), hi.min(b1));
                        (
                            grid.lines.partition_point(|&v| v < x0),
                            grid.lines.partition_point(|&v| v <= x1),
                        )
                    };
                    let mut bloat = grown(r, info.width);
                    for _ in 0..5 {
                        let (i0, i1) = range(bloat);
                        if i1 >= i0 + 2 {
                            break;
                        }
                        bloat = grown(bloat, info.width);
                    }
                    let (i0, i1) = range(bloat);
                    let nww = grid.ww.len();
                    // The steps of the wire that join two of the points in the range, and the
                    // step on either side of a single point.
                    let first = i0.saturating_sub(usize::from(i1 <= i0 + 1));
                    for i in first..i1 {
                        if i + 1 >= grid.lines.len() || grid.lines[i] < lo || grid.lines[i + 1] > hi
                        {
                            continue;
                        }
                        let site = i * nww + k as usize;
                        if grid.ww_has(site) && e.across.get(l).is_some_and(|a| site < a.len()) {
                            bump(e, 2 + l as u32, site);
                        }
                    }
                    continue;
                }
                let grid = &g.grids[l];
                let Ok(i) = grid.lines.binary_search(&across(w.a)) else {
                    continue;
                };
                let (lo, hi) = (along(w.a).min(along(w.b)), along(w.a).max(along(w.b)));
                // The marker grown by the width of the wire, and by it again while fewer than two
                // grid points of the wire lie in it, at most four more times; the points in it
                // after that are marked, however few (`FlexDR_init.cpp`, the bloat of the marker).
                let range = |bloat: Rect| {
                    let (b0, b1) = if info.horizontal {
                        (bloat.lo.x, bloat.hi.x)
                    } else {
                        (bloat.lo.y, bloat.hi.y)
                    };
                    let (x0, x1) = (lo.max(b0), hi.min(b1));
                    (
                        grid.coords.partition_point(|&v| v < x0),
                        grid.coords.partition_point(|&v| v <= x1),
                    )
                };
                let mut bloat = grown(r, info.width);
                for _ in 0..5 {
                    let (c0, c1) = range(bloat);
                    if c1 >= c0 + 2 {
                        break;
                    }
                    bloat = grown(bloat, info.width);
                }
                let (c0, c1) = range(bloat);
                for c in c0..c1 {
                    let n = grid.node(i as u32, c as u32) as usize;
                    bump(e, 0, n);
                }
            } else {
                let v = &vias[k];
                if !at(v.at) || by_net.contains(&m) {
                    continue;
                }
                let mut shapes = Vec::new();
                via_shapes(input, v, ids[m], &mut shapes);
                if !shapes.iter().any(|s| s.layer == lib && touches(s.rect, r)) {
                    continue;
                }
                let bottom = input.vias[v.via as usize].bottom;
                let Some(l) = kit.layers.iter().position(|i| i.lib == bottom) else {
                    // An access via from below the range: its marker count is the one of the
                    // pin node it is the via of.
                    if let Some(p) = g.pins.find(ids[m], v.at, v.via) {
                        let n = g.n_nodes as usize + p as usize;
                        if e.via[n] == 0 {
                            bump(e, 1, n);
                            by_net.push(m);
                        }
                    }
                    continue;
                };
                let horizontal = kit.layers[l].horizontal;
                let (across, along) = if horizontal {
                    (v.at.y, v.at.x)
                } else {
                    (v.at.x, v.at.y)
                };
                let grid = &g.grids[l];
                let (Ok(i), Ok(c)) = (
                    grid.lines.binary_search(&across),
                    grid.coords.binary_search(&along),
                ) else {
                    continue;
                };
                let n = grid.node(i as u32, c as u32) as usize;
                if e.via[n] == 0 {
                    bump(e, 1, n);
                    by_net.push(m);
                }
            }
        }
        // The access via of a pin that has no metal of its own in the clip (it is in the fixed
        // shapes): the pin node carries the marker when a pad or the cut meets it.
        for (p, pin) in g.pins.nodes.iter().enumerate() {
            let n = g.n_nodes as usize + p;
            let meets = [pin.bottom, pin.cut, pin.top]
                .into_iter()
                .flatten()
                .any(|x| x.lib == lib && touches(x.rect, r));
            if !meets {
                continue;
            }
            let Some(m) = ids.iter().position(|&x| x == pin.net) else {
                continue;
            };
            if !by_net.contains(&m) && e.via[n] == 0 {
                bump(e, 1, n);
                by_net.push(m);
            }
        }
    }
}

/// What the routing of one clip gives per plan: the new wires and vias and the points the pins
/// with a set are at, or `None` to keep the old metal.
pub(super) type Routed = Option<(Vec<RoutedWire>, Vec<RoutedVia>, Vec<(u32, Terminal)>)>;

/// What a clip gives: the routes, the searches, whether it was refused (the old metal of every
/// plan stays), the searches that found no path and the most times one net was routed.
pub(super) type Window = (Vec<Routed>, u64, bool, u64, u32, ClipStat);

/// What a clip reports besides its routes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ClipStat {
    /// The nets the queue of the clip routed at least once.
    pub searched: u64,
    /// The counters of the clip (set by `route_plans`).
    pub ctr: Option<Box<Counters>>,
    /// What the clip saw: its area, the metal of every net in reach, the metal of its own nets
    /// (set by `route_plans`, for the count of clips refused again unchanged).
    pub sig: u64,
    /// The violations over the clip at its start and at its end (0 and 0 for a clip that did not
    /// run).
    pub init: usize,
    /// See `init`.
    pub after: usize,
}

/// The most tries of one plan.
fn most(tries: &[u32]) -> u32 {
    tries.iter().copied().max().unwrap_or(0)
}

/// The shapes of a route.
fn shapes_of(
    kit: &Kit<'_>,
    input: &DetailedInput,
    id: u32,
    wires: &[RoutedWire],
    vias: &[RoutedVia],
) -> Vec<Shape> {
    let mut out = Vec::new();
    for x in wires {
        out.push(wire_shape(kit, x, id));
    }
    for v in vias {
        via_shapes(input, v, id, &mut out);
    }
    out
}

/// The centre line of a wire as a rectangle.
fn line_of(w: &RoutedWire) -> Rect {
    Rect {
        lo: Point {
            x: w.a.x.min(w.b.x),
            y: w.a.y.min(w.b.y),
        },
        hi: Point {
            x: w.a.x.max(w.b.x),
            y: w.a.y.max(w.b.y),
        },
    }
}

/// The box that holds the rectangles, grown by `m` on every side; `None` for no rectangle.
fn hull(it: impl Iterator<Item = Rect>, m: i32) -> Option<Rect> {
    it.reduce(|a, b| a.union(&b)).map(|r| grown(r, m))
}

/// The regions to check around the rectangles `rs`, each grown by `m`: the cells of a grid of
/// side `cell` that they meet, runs of cells in a row joined. The cells are disjoint, so a
/// violation is owned by one region, and a long route is checked along its length, not in the box
/// around it.
fn regions_of(rs: impl Iterator<Item = Rect>, m: i32, cell: i32) -> Vec<Rect> {
    let at = |v: i32| v.div_euclid(cell);
    let mut cells: Vec<(i32, i32)> = Vec::new();
    for r in rs {
        let r = grown(r, m);
        for y in at(r.lo.y)..=at(r.hi.y) {
            for x in at(r.lo.x)..=at(r.hi.x) {
                cells.push((y, x));
            }
        }
    }
    cells.sort_unstable();
    cells.dedup();
    let mut out: Vec<Rect> = Vec::new();
    let mut i = 0;
    while i < cells.len() {
        let mut j = i;
        while j + 1 < cells.len()
            && cells[j + 1].0 == cells[i].0
            && cells[j + 1].1 == cells[j].1 + 1
        {
            j += 1;
        }
        out.push(Rect {
            lo: Point {
                x: cells[i].1 * cell,
                y: cells[i].0 * cell,
            },
            hi: Point {
                x: (cells[j].1 + 1) * cell,
                y: (cells[i].0 + 1) * cell,
            },
        });
        i = j + 1;
    }
    out
}

/// The fewest windows of the check by regions, and the live shapes one window holds beyond
/// that: a window is checked again from a local engine of its shapes, so it is small.
const CHECK_PARTS: u64 = 1024;
const CHECK_SHAPES: u64 = 4096;

/// Test switch: one engine edit per window instead of one per colour, to compare the two. A
/// process-wide value; a test that sets it must run alone in its process.
#[doc(hidden)]
pub static EDIT_PER_WINDOW: AtomicBool = AtomicBool::new(false);

/// A part of a check: a region and the one layer checked in it.
type Part = (Rect, u16);

/// The layers an edit of shapes on layer `l` can change violations on: the layer itself, the
/// metals next to a cut layer and the cut layers next to a metal (as the checker pairs them,
/// [`sc_drc::Tech::cut_neighbours`]), and for each of these cut layers the one above that has a
/// `LAYER` spacing table with it, whose violations it reports ([`sc_drc::Tech::cut_partners`]).
fn layers_of(tech: &sc_drc::Tech, l: u16) -> Vec<u16> {
    let mut out = vec![l];
    if tech.layers.get(usize::from(l)).map(|t| t.kind) == Some(LayerKind::Cut) {
        let (below, above) = tech.cut_neighbours(usize::from(l));
        out.extend(
            [below, above]
                .into_iter()
                .flatten()
                .filter_map(|x| u16::try_from(x).ok()),
        );
    } else {
        for (c, t) in tech.layers.iter().enumerate() {
            let (below, above) = tech.cut_neighbours(c);
            if t.kind == LayerKind::Cut
                && (below == Some(usize::from(l)) || above == Some(usize::from(l)))
                && let Ok(c) = u16::try_from(c)
            {
                out.push(c);
            }
        }
    }
    for k in 0..out.len() {
        let [_, above] = tech.cut_partners(usize::from(out[k]));
        if let Some(a) = above.and_then(|a| u16::try_from(a).ok())
            && !out.contains(&a)
        {
            out.push(a);
        }
    }
    out
}

/// The parts to check around the shapes `shapes`: per layer an edit of them can change
/// ([`layers_of`]) the regions of the shapes ([`regions_of`], grown by the reach of an edit on that layer),
/// cut to `win`, where the violations are counted. A cell is at least `floor` wide, so a layer
/// with a small halo does not split a route into many cells.
fn parts_of(
    tech: &sc_drc::Tech,
    floor: i32,
    win: Rect,
    shapes: impl Iterator<Item = (u16, Rect)>,
) -> Vec<Part> {
    let mut by: BTreeMap<u16, Vec<Rect>> = BTreeMap::new();
    for (l, r) in shapes {
        for t in layers_of(tech, l) {
            by.entry(t).or_default().push(r);
        }
    }
    let mut out = Vec::new();
    for (l, rs) in by {
        let m = tech.edit_reach(usize::from(l)).max(1);
        for r in regions_of(rs.into_iter(), m, (2 * m).max(floor)) {
            let c = Rect {
                lo: Point {
                    x: r.lo.x.max(win.lo.x),
                    y: r.lo.y.max(win.lo.y),
                },
                hi: Point {
                    x: r.hi.x.min(win.hi.x),
                    y: r.hi.y.min(win.hi.y),
                },
            };
            if c.lo.x < c.hi.x && c.lo.y < c.hi.y {
                out.push((c, l));
            }
        }
    }
    out
}

/// True when the part checks the violation `v`.
fn in_parts(parts: &[Part], v: &Violation) -> bool {
    parts
        .iter()
        .any(|(r, l)| r.contains(v.rect.lo) && *l == v.layer)
}

/// The violations the parts check, each once.
fn check_in(e: &Engine, parts: &[Part]) -> Vec<Violation> {
    let mut out: Vec<Violation> = parts
        .iter()
        .flat_map(|(r, l)| e.check_layers(*r, |x| x == *l))
        .collect();
    sc_drc::violation::canonical(&mut out);
    out
}

/// The violations of a local engine that count for a clip: those whose box meets `area`, as the
/// reference takes the markers whose box meets the box of the worker (`queryMarker`). A violation
/// is owned by one point, which lies out of `area` when a wire along its edge shorts a shape: the
/// engine is checked over everything it holds, so the owning point of a violation that meets the
/// area is in.
fn clip_violations(local: &Engine, area: Rect) -> Vec<Violation> {
    let hull = local
        .shapes
        .iter()
        .zip(&local.shape_alive)
        .filter(|(_, alive)| **alive)
        .fold(area, |h, (s, _)| Rect {
            lo: Point {
                x: h.lo.x.min(s.rect.lo.x),
                y: h.lo.y.min(s.rect.lo.y),
            },
            hi: Point {
                x: h.hi.x.max(s.rect.hi.x),
                y: h.hi.y.max(s.rect.hi.y),
            },
        });
    local
        .check_local(grown(hull, 1))
        .into_iter()
        .filter(|v| touches(area, v.rect))
        .collect()
}

/// The layer and box of the polygon of each live shape of `ids`.
fn polys_of(e: &Engine, ids: &[u32]) -> Vec<(u16, Rect)> {
    ids.iter()
        .filter(|&&s| e.shape_alive.get(s as usize) == Some(&true))
        .filter_map(|&s| {
            let p = *e.shape_poly.get(s as usize)?;
            let q = e.polys.get(p as usize)?;
            (p != u32::MAX).then_some((q.layer, q.bbox))
        })
        .collect()
}

/// Replaces the shapes `remove` of `e` by `add` and returns the new indexes and the parts to
/// check again. A polygon's shape rules (area, width) are owned at its anchor, which lies in its
/// box and not necessarily near the edited shapes, so the parts also hold the boxes of the
/// polygons the edit removed (a piece of one that the edit cut off is inside its box) and of the
/// polygons it built.
fn edit_with_parts(
    e: &mut Engine,
    remove: &[u32],
    add: &[Shape],
    floor: i32,
    win: Rect,
) -> (Vec<u32>, Vec<Part>) {
    let mut boxes: Vec<(u16, Rect)> = polys_of(e, remove);
    boxes.extend(
        remove
            .iter()
            .filter(|&&s| e.shape_alive.get(s as usize) == Some(&true))
            .map(|&s| (e.shapes[s as usize].layer, e.shapes[s as usize].rect)),
    );
    boxes.extend(add.iter().map(|s| (s.layer, s.rect)));
    let (ids, _, _) = e.edit(remove, add);
    boxes.extend(polys_of(e, &ids));
    let parts = parts_of(&e.tech.clone(), floor, win, boxes.into_iter());
    (ids, parts)
}

/// The violations the parts hold, owned inside `win`.
fn now_in(e: &Engine, parts: &[Part], win: Rect) -> Vec<Violation> {
    let mut now = check_in(e, parts);
    now.retain(|v| win.contains(v.rect.lo));
    now
}

/// What [`try_edit`] did.
struct Tried {
    /// The violations owned inside the window in the parts of the edit, after it.
    now: Vec<Violation>,
    /// True when the new shapes stayed.
    kept: bool,
    /// The nanoseconds of the edit and of the check of its parts (metrics only).
    edit_ns: u64,
    check_ns: u64,
}

/// Replaces the shapes `mine` of `local` by `news` and keeps them when the parts of the edit hold
/// no more violations than before, or always with `keep_all` (`viol`, the violations owned inside `win`, is updated), else
/// puts the shapes `old` back; `mine` holds the live shapes of the net afterwards. `compact` runs
/// after every edit; `None` when it fails, the engine then is in a state to drop.
#[allow(clippy::too_many_arguments, reason = "the state of one window")]
fn try_edit(
    local: &mut Engine,
    mine: &mut Vec<u32>,
    news: &[Shape],
    old: &[Shape],
    viol: &mut Vec<Violation>,
    floor: i32,
    win: Rect,
    keep_all: bool,
    compact: &impl Fn(&mut Engine) -> bool,
) -> Option<Tried> {
    let t0 = lap();
    let (new_ids, area) = edit_with_parts(local, mine, news, floor, win);
    if !compact(local) {
        return None;
    }
    let mut edit_ns = ns_since(t0);
    // The violations the window held in these parts, and as it counts them now.
    let t0 = lap();
    let was = viol.iter().filter(|v| in_parts(&area, v)).count();
    let now = now_in(local, &area, win);
    let check_ns = ns_since(t0);
    if keep_all || now.len() <= was {
        viol.retain(|v| !in_parts(&area, v));
        viol.extend(now.iter().copied());
        *mine = new_ids;
        return Some(Tried {
            now,
            kept: true,
            edit_ns,
            check_ns,
        });
    }
    let t0 = lap();
    let (back, _, _) = local.edit(&new_ids, old);
    *mine = back;
    let compacted = compact(local);
    edit_ns += ns_since(t0);
    compacted.then_some(Tried {
        now,
        kept: false,
        edit_ns,
        check_ns,
    })
}

/// Routes the plans of a clip one net at a time and keeps the final state when the clip has no
/// more violations than at its start (at most five times as many in an `All` row), else the best
/// state on the way when it has fewer than the start, else the old metal of every plan.
///
/// This is the per-net queue of `TritonRoute-WXL` (A. B. Kahng, L. Wang, B. Xu, IEEE TCAD 2022,
/// Alg. 11 and 12) with the rip-up modes and the write-back of its implementation in `OpenROAD`
/// (`FlexDR_maze.cpp`, `route_queue_main`; `FlexDR_end.cpp`, `end`). The queue starts with the
/// nets of the mode of the row (see [`run_queue`]). A net taken from the queue is ripped up and
/// routed again among the current metal of the others, and only the region around its old and new
/// metal is checked, by one engine of the shapes around the clip that stays for the clip. The new
/// route stays whatever it leaves. The other owners of the violations at the new metal, the
/// aggressors, go to the end of the queue, and so does the net itself when it owns one; those
/// violations are more markers for the later searches of the clip, which decay after every
/// reroute. A net is routed at most `maze_end_iter` times.
///
/// Serial inside the clip: the queue is ordered by its own results. The clips of a colour run
/// in parallel and read the same engine, so the result is the same at any thread count. Memory,
/// once per running clip: the clip graph, two copies of its marks, the search memory, the engine
/// of the shapes around the clip and the metal of its plans, and the dead shapes of its edits
/// (each try adds the new metal and retires the old: up to `maze_end_iter` times 2 times the
/// metal of the plans).
///
/// Returns per plan the new metal (`None` keeps the old one), the searches, whether the clip was
/// refused (it keeps the old metal of all plans) and the searches that found no path.
#[allow(clippy::too_many_arguments, reason = "the inputs of one window")]
fn route_plans(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &Pins<'_>,
    guides: &[NetGuide],
    prices: Prices,
    engine: &Store,
    w: &RWin,
    plans: &[RipPlan],
    row: &Row,
    every: bool,
    row0: Option<initdr::Row0<'_>>,
    job: &Job,
) -> Window {
    if plans.is_empty() {
        return route_plans_in(
            kit,
            input,
            pins,
            guides,
            prices,
            engine,
            w,
            plans,
            row,
            every,
            row0,
            &mut Probe::default(),
        );
    }
    #[allow(
        clippy::disallowed_methods,
        reason = "the busy time of a window goes to a metric and never to a result"
    )]
    let t0 = std::time::Instant::now();
    let mut probe = Probe {
        job: Some(job.clone()),
        ..Probe::default()
    };
    let mut out = route_plans_in(
        kit, input, pins, guides, prices, engine, w, plans, row, every, row0, &mut probe,
    );
    let ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let mut ctr = probe.ctr;
    if ctr.windows == 0 {
        // The window was cut before its graph was built.
        ctr.windows = 1;
    }
    ctr.busy_ns = ns;
    if out.2 {
        ctr.refused = 1;
        ctr.refused_searches = ctr.searches;
        ctr.refused_pops = ctr.pops;
        ctr.refused_busy_ns = ns;
    }
    out.5.ctr = Some(Box::new(ctr));
    out.5.sig = probe.sig;
    out
}

/// What `route_plans_in` hands back besides the window: its counters and its signature.
#[derive(Default)]
struct Probe {
    ctr: Counters,
    sig: u64,
    /// The job whose cancel ends the searches of the window.
    job: Option<Job>,
}

/// What a window saw: its area, the shapes around it (the sum of their hashes, so the order does
/// not matter) and the metal and terminals of its own nets. Hashed with
/// `std::hash::DefaultHasher::new()`, which has fixed keys and gives the same value for the same
/// input within one build: a signature is compared within one process only (its equality feeds
/// `refused_same`) and never stored, so the fast hasher is used on this per-window path rather
/// than one that is stable across builds.
fn signature(w: &RWin, context: &[Shape], plans: &[RipPlan]) -> u64 {
    use std::hash::{Hash, Hasher};
    let one = |f: &dyn Fn(&mut std::hash::DefaultHasher)| {
        let mut h = std::hash::DefaultHasher::new();
        f(&mut h);
        h.finish()
    };
    let mut sum = one(&|h| w.rect.hash(h));
    for s in context {
        sum = sum.wrapping_add(one(&|h| s.hash(h)));
    }
    for p in plans {
        sum = sum.wrapping_add(one(&|h| {
            p.net.hash(h);
            p.terms.hash(h);
            for x in &p.inside {
                (x.a, x.b, x.layer).hash(h);
            }
            for v in &p.inside_vias {
                (v.via, v.at).hash(h);
            }
        }));
    }
    sum
}

#[allow(clippy::too_many_arguments, reason = "route_plans and its probe")]
fn route_plans_in(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &Pins<'_>,
    guides: &[NetGuide],
    prices: Prices,
    engine: &Store,
    w: &RWin,
    plans: &[RipPlan],
    row: &Row,
    every: bool,
    row0: Option<initdr::Row0<'_>>,
    probe: &mut Probe,
) -> Window {
    let first = row0.is_some();
    let none: Vec<Routed> = vec![None; plans.len()];
    if plans.is_empty() {
        return (none, 0, false, 0, 0, ClipStat::default());
    }
    let nl = kit.layers.len();
    let reach = gap(kit) + kit.tech.max_halo();
    let size = (
        usize::from(w.hi.0 - w.lo.0) + 1,
        usize::from(w.hi.1 - w.lo.1) + 1,
    );
    // The graph over every track of the clip, as the reference builds the graph of its worker.
    let mut uses: Vec<LayerUse> = kit
        .layers
        .iter()
        .map(|_| LayerUse {
            forced: Vec::new(),
            coords: Vec::new(),
        })
        .collect();
    // The other points of the pins that may move: those inside the window, per plan and terminal.
    let sets: Vec<Vec<Vec<Terminal>>> = plans.iter().map(|p| offered(pins, w.rect, p)).collect();
    for (p, set) in plans.iter().zip(&sets) {
        let now = pins.terminals(p.net);
        for (k, &(l, at, pin)) in p.terms.iter().enumerate() {
            let t = pin.and_then(|q| now.get(q as usize));
            let low = t.is_some_and(|t| via_below(kit, input, t.via));
            force_pin_point(kit, &mut uses, usize::from(l), at, low);
            if pin.is_some() {
                // Every other point of the pin is a grid line of its own, as in the first pass.
                for a in &set[k] {
                    let low = via_below(kit, input, a.via);
                    force_pin_point(kit, &mut uses, usize::from(a.layer), a.at, low);
                }
            }
        }
    }
    // The lines of the route objects of the nets (`initTrackCoords_route`): the wires and vias the
    // plans lose, and in row 0 the wires of track assignment, which are the routes there.
    let ta: Vec<(u32, RoutedWire)> = row0
        .map(|r| r.metal.pieces(kit, r.map, r.me, grown(w.rect, reach)))
        .unwrap_or_default();
    for p in plans {
        for x in &p.inside {
            force_route_wire(kit, &mut uses, usize::from(x.layer), x.a, x.b, w.rect);
        }
        for v in &p.inside_vias {
            let Some(d) = input.vias.get(v.via as usize) else {
                continue;
            };
            let on = |lib| kit.layers.iter().position(|x| x.lib == lib);
            force_route_via(kit, &mut uses, on(d.bottom), on(d.top), v.at);
        }
    }
    for (_, x) in &ta {
        force_route_wire(kit, &mut uses, usize::from(x.layer), x.a, x.b, w.rect);
    }
    let mut graph = WindowGraph::build(kit, w.rect, w.lo, size, &uses);
    if graph.too_large {
        // The old metal stays and every plan counts as failed in the iteration; the pass says
        // so in a note (`RTE0040`).
        probe.ctr.too_large = 1;
        return (none, 0, false, plans.len() as u64, 0, ClipStat::default());
    }
    drop(uses);
    let (track, offs) = graph.node_split();
    probe.ctr.graph(
        u64::from(graph.n_nodes),
        track,
        offs,
        u64::from(graph.n_nodes),
    );
    let mut terms: Vec<Vec<Term>> = Vec::with_capacity(plans.len());
    for (p, set) in plans.iter().zip(&sets) {
        let now = pins.terminals(p.net);
        // One terminal per part of the kept metal: any of its points reaches it; a part of
        // several reaches the window through kept metal.
        let mut v: Vec<Term> = Vec::new();
        let mut of: Vec<u32> = Vec::new();
        for (k, &(l, at, pin)) in p.terms.iter().enumerate() {
            let at_node = graph.terminal(kit, usize::from(l), at, input.nets[p.net as usize].id);
            if let Some(pin) = pin {
                forbid_planar(&mut graph, kit, &now[pin as usize]);
            }
            if let Some(i) = of.iter().position(|&x| x == p.groups[k]) {
                if let Some(n) = at_node {
                    v[i].nodes.push(n);
                } else {
                    v[i].nodes.clear();
                }
                v[i].price.push(0);
            } else {
                of.push(p.groups[k]);
                let mut term = Term {
                    nodes: at_node.into_iter().collect(),
                    price: vec![0],
                    ..Term::default()
                };
                // A pin alone in its part with an access via is a pin node: the route starts or
                // ends at it and pays its via on the edge (the point it is at is the one of
                // index 0).
                let alone =
                    !p.kept[k] && p.groups.iter().filter(|&&g| g == p.groups[k]).count() == 1;
                let pin_node = |graph: &mut WindowGraph, t: &Terminal| {
                    graph
                        .add_pin(kit, input, input.nets[p.net as usize].id, t)
                        .map(|q| graph.n_nodes + q)
                };
                if let Some(pin) = pin
                    && alone
                    && let Some(n) = pin_node(&mut graph, &now[pin as usize])
                {
                    term.nodes = vec![n];
                }
                // A pin alone in its part, with other points in the window: the route ends at the
                // best of them.
                if let (Some(n0), Some(pin)) = (at_node, pin)
                    && !set[k].is_empty()
                {
                    let cur = now[pin as usize];
                    let n0 = term.nodes.first().copied().unwrap_or(n0);
                    let (mut nodes, mut price) = (vec![n0], vec![0u32]);
                    let (mut idx, mut pts) = (vec![0u16], vec![cur]);
                    for (a, alt) in set[k].iter().enumerate() {
                        let Some(grid) = graph.grid_node(kit, usize::from(alt.layer), alt.at)
                        else {
                            continue;
                        };
                        let n = pin_node(&mut graph, alt).unwrap_or(grid);
                        if nodes.contains(&n) {
                            continue;
                        }
                        forbid_planar(&mut graph, kit, alt);
                        nodes.push(n);
                        price.push(prices.access as u32);
                        idx.push(a as u16 + 1);
                        pts.push(*alt);
                    }
                    if nodes.len() > 1 {
                        term.pin = Some(pin);
                        term.nodes = nodes;
                        term.price = price;
                        term.idx = idx;
                        term.pts = pts;
                    }
                }
                v.push(term);
            }
        }
        terms.push(v);
    }
    for (p, set) in plans.iter().zip(&sets) {
        for (k, &(l, at, pin)) in p.terms.iter().enumerate() {
            graph.own_point(kit, usize::from(l), at, input.nets[p.net as usize].id);
            if pin.is_some() {
                for a in &set[k] {
                    graph.own_point(
                        kit,
                        usize::from(a.layer),
                        a.at,
                        input.nets[p.net as usize].id,
                    );
                }
            }
        }
    }
    graph.finish(kit);
    // The shapes around the window. The metal of the members that keep it
    // stays in the engine, so it and the wires it loses are left out of the context, and the
    // parts of those wires outside the window are put in.
    let q = grown(w.rect, reach);
    let skip: Vec<u32> = {
        let mut v: Vec<u32> = plans
            .iter()
            .filter(|p| p.defer)
            .flat_map(|p| p.lost.iter().copied())
            .collect();
        v.sort_unstable();
        v
    };
    let mut context: Vec<Shape> = Vec::new();
    for id in engine.ids_in(q) {
        if skip.binary_search(&id).is_err() {
            context.push(engine.shapes()[id as usize]);
        }
    }
    // Row 0: the wires of track assignment that no clip has replaced yet are metal of their nets.
    let starting = !ta.is_empty();
    for (net, w) in &ta {
        context.push(wire_shape(kit, w, input.nets[*net as usize].id));
    }
    for p in plans.iter().filter(|p| p.defer) {
        let id = input.nets[p.net as usize].id;
        context.extend(p.keep.iter().map(|w| wire_shape(kit, w, id)));
    }
    probe.sig = signature(w, &context, plans);
    // The nets that are no member cannot be routed again in the clip: their metal is held, at
    // the routed price, and no violation names it.
    let movable: Vec<u32> = {
        let mut v: Vec<u32> = plans
            .iter()
            .map(|p| input.nets[p.net as usize].id)
            .collect();
        v.sort_unstable();
        v
    };
    let marked = grown(w.rect, kit.tech.max_halo());
    if skip.is_empty() && !starting {
        // The polygons of the clip, whole, from the shapes around it, built here in the task.
        let Ok(local) = engine.local_engine(marked) else {
            return (none, 0, false, plans.len() as u64, 0, ClipStat::default());
        };
        mark_engine(&mut graph, kit, &local, marked, Some(&movable), &input.held);
    } else {
        let Ok((own, _)) = Engine::build_in(
            engine.tech().clone(),
            context.clone(),
            engine.scope(),
            Some(marked),
        ) else {
            return (none, 0, false, plans.len() as u64, 0, ClipStat::default());
        };
        mark_engine(&mut graph, kit, &own, marked, Some(&movable), &input.held);
    }
    let nodes = graph.total_nodes();
    let mut search = Search::new(nodes, nl, size);
    if let Some(job) = &probe.job {
        search.watch(job);
    }
    let base = graph.marks.clone();
    let mut router = Router {
        kit,
        input,
        graph,
        prices,
        rect: w.rect,
    };
    let members: Vec<Member<'_>> = plans
        .iter()
        .zip(terms)
        .map(|(p, terms)| Member {
            net: p.net,
            cells: &guides[p.net as usize].cells,
            terms,
            points: p.terms.clone(),
            wires: p.inside.clone(),
            vias: p.inside_vias.clone(),
            access: p.access.clone(),
            empty: p.empty,
        })
        .collect();
    let live = vec![true; members.len()];
    let out = run_queue(
        kit,
        input,
        w,
        &mut router,
        &mut search,
        &members,
        &live,
        (engine.tech().clone(), engine.scope(), context),
        &base,
        every,
        true,
        first,
        row.maze_end_iter.max(1),
        row,
        grown(w.rect, strategy::DRC_SAFE_DIST),
    );
    let mut ctr = std::mem::take(&mut search.ctr);
    ctr.pin_nodes.add(router.graph.pins.nodes.len() as u64);
    ctr.marks_bytes
        .add(router.graph.marks.bytes() + router.graph.pins.bytes());
    ctr.base_bytes.add(base.bytes());
    ctr.tables_bytes.add(search.table_bytes());
    ctr.record_bytes.add(search.record_bytes());
    probe.ctr.merge(&ctr);
    out
}

/// Per terminal of `p` the other points of its pin that lie in the window `rect` (half open, as
/// in the first pass); empty for a terminal that is no pin with a set, or whose part holds kept
/// metal or other terminals (kept metal that ends at the pin would be left at an empty point, and
/// the route reaches a joined pin through the others; only a pin reached where a path ends can
/// move).
fn offered(pins: &Pins<'_>, rect: Rect, p: &RipPlan) -> Vec<Vec<Terminal>> {
    // The terminals per part, counted once.
    let mut sorted = p.groups.clone();
    sorted.sort_unstable();
    let count = |g: u32| sorted.partition_point(|&x| x <= g) - sorted.partition_point(|&x| x < g);
    p.terms
        .iter()
        .enumerate()
        .map(|(k, &(_, _, pin))| {
            let Some(pin) = pin else { return Vec::new() };
            if !pins.has_set(p.net, pin) || p.kept[k] || count(p.groups[k]) != 1 {
                return Vec::new();
            }
            pins.others(p.net, pin)
                .into_iter()
                .filter(|a| {
                    a.at.x >= rect.lo.x
                        && a.at.x < rect.hi.x
                        && a.at.y >= rect.lo.y
                        && a.at.y < rect.hi.y
                })
                .collect()
        })
        .collect()
}

/// Makes the point each pin of `access` is at the one of index 0 of its terminal in `terms`
/// (what a search does not report as a move), and gives the price of the old one to the point it
/// left.
fn at_current(terms: &mut [Term], access: &[(u32, Terminal)]) {
    for t in terms {
        let Some(pin) = t.pin else { continue };
        let Some(cur) = access.iter().find(|e| e.0 == pin).map(|e| e.1) else {
            continue;
        };
        if let (Some(z), Some(q)) = (
            t.idx.iter().position(|&x| x == 0),
            t.pts.iter().position(|x| *x == cur),
        ) && z != q
        {
            t.idx.swap(z, q);
            t.price.swap(z, q);
        }
    }
}

/// A net of a queue: what it is routed from and the metal it has.
pub(super) struct Member<'a> {
    /// The net index.
    pub net: u32,
    /// Its guide cells.
    pub cells: &'a [(u8, u16, u16)],
    /// The terminals of its search.
    pub terms: Vec<Term>,
    /// The points of its terminals: layer, point and the pin, when it is one.
    pub points: Vec<(u8, Point, Option<u32>)>,
    /// Its metal in the window now.
    pub wires: Vec<RoutedWire>,
    /// Its vias in the window now.
    pub vias: Vec<RoutedVia>,
    /// The pins with a set of points inside the window and the points they are at: their access
    /// vias are among `vias` and a result carries them.
    pub access: Vec<(u32, Terminal)>,
    /// The net starts out of the clip (the row's mode rips it up front): it has no metal in the
    /// marks or the checker of the clip until it is routed, and its preferred access vias stay
    /// reserved; else it keeps its metal and is routed when a violation names it. Only a live
    /// member can be empty.
    pub empty: bool,
}

/// Multiplies the marker counts of `e` by `f` and drops the fraction (`decayMarkerCost` of the
/// reference: an integer count times a float, so a count of 10 at 0.95 is 9, then 8, and ends at
/// zero after ten reroutes).
/// Only the counts above zero are visited (`Extra::on`); a zero stays zero, and a count that falls
/// to zero leaves the list.
fn decay(e: &mut Extra, f: f32) {
    let (wire, via, across) = (&mut e.wire, &mut e.via, &mut e.across);
    e.on.retain(|&(kind, i)| {
        let v = match kind {
            0 => &mut wire[i as usize],
            1 => &mut via[i as usize],
            k => &mut across[k as usize - 2][i as usize],
        };
        *v = (*v as f32 * f) as u32;
        *v > 0
    });
}

/// Marks the metal of the members other than `i` inside `near`, member by member in index
/// order: see [`mark_member`]. `ids` holds the owner of each member.
#[allow(clippy::too_many_arguments, reason = "the state of one queue")]
#[cfg(test)]
fn mark_others(
    router: &mut Router<'_>,
    ids: &[u32],
    current: &[(Vec<RoutedWire>, Vec<RoutedVia>)],
    access: &[Vec<(u32, Terminal)>],
    placed: &[bool],
    i: usize,
    near: Rect,
) {
    for j in (0..current.len()).filter(|&j| j != i) {
        mark_member(router, ids, current, access, placed, j, near);
    }
}

/// Marks the metal of member `j` inside `near`: a routed member as its wires, vias and the pads
/// of its access vias, a member that is not routed yet (an empty start) only by the access via of
/// each of its pins where the pin is now (both pads and the cut), which stays reserved.
#[allow(clippy::too_many_arguments, reason = "the state of one queue")]
fn mark_member(
    router: &mut Router<'_>,
    ids: &[u32],
    current: &[(Vec<RoutedWire>, Vec<RoutedVia>)],
    access: &[Vec<(u32, Terminal)>],
    placed: &[bool],
    j: usize,
    near: Rect,
) {
    let (kit, input) = (router.kit, router.input);
    let pad = |router: &mut Router<'_>, t: &Terminal, owner: u32| {
        if let Some(v) = t.via
            && let Some(r) = via_pad(input, v, kit.layers[usize::from(t.layer)].lib, t.at)
            && touches(near, r)
        {
            let mask = kit.masks.pad(kit.layers[usize::from(t.layer)].lib, t.at);
            router
                .graph
                .mark_metal_of(kit, usize::from(t.layer), r, mask, owner);
        }
    };
    let (wires, vias) = &current[j];
    if !placed[j] {
        // The access via of each pin where the pin is now.
        for (_, t) in &access[j] {
            if let Some(v) = t.via
                && touches(near, Rect { lo: t.at, hi: t.at })
            {
                let part = PieceRoute {
                    vias: vec![RoutedVia { via: v, at: t.at }],
                    ..PieceRoute::default()
                };
                mark_route(router, &part, ids[j]);
            }
        }
        return;
    }
    let part = PieceRoute {
        wires: wires
            .iter()
            .filter(|x| touches(near, line_of(x)))
            .copied()
            .collect(),
        vias: vias
            .iter()
            .filter(|v| touches(near, Rect { lo: v.at, hi: v.at }))
            .copied()
            .collect(),
        ..PieceRoute::default()
    };
    mark_route(router, &part, ids[j]);
    // The pad of an access via the other net holds at its point.
    for (_, t) in &access[j] {
        pad(router, t, ids[j]);
    }
}

/// The members whose metal is an obstacle of the others at the start of a queue: all, but the
/// ones that start empty, which have none until each is routed.
fn initial_placed(empty: &[bool], live: &[bool]) -> Vec<bool> {
    empty.iter().zip(live).map(|(&e, &l)| !(e && l)).collect()
}

/// An entry of the queue of a clip (`RouteQueueEntry` of the reference): the net to route, the
/// number of times it had been routed when the entry was made (an entry whose stamp is not the
/// net's count now is stale and skipped) and the net whose check made the entry, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    /// The member.
    pub net: usize,
    /// Whether the entry routes the member (else it checks it: the violations of the member are
    /// read again and their owners queued).
    pub route: bool,
    /// The routes the member had when the entry was made.
    pub stamp: u32,
    /// The member whose check made the entry.
    pub checking: Option<usize>,
}

/// The entries of one update of the queue in the order they are pushed: by the number of
/// reroutes, then the owner of the net (the reference sorts by net name, then id; the router has
/// no names), then the net that made the entry.
fn batch(mut entries: Vec<Entry>, ids: &[u32]) -> Vec<Entry> {
    entries.sort_by_key(|e| (e.stamp, ids[e.net], e.checking.map(|c| ids[c])));
    entries.dedup();
    entries
}

/// The entries that a check of the violations `marks` makes (`route_queue_update_queue` and
/// `route_queue_update_from_marker` of the reference): the aggressor of a violation is routed and
/// its victim only checked; when the aggressor cannot move (a fixed shape, a supply net, none) the
/// nets of the violation that can move are routed. `victim` is the member whose check found the
/// violations (it is the victim of each, the other owner the aggressor), or none for the markers
/// of the start of a clip, whose first owner is the victim and the second the aggressor.
/// `checking` is the member the entries are made for. The routes come first, then the checks,
/// each in the order of [`batch`]. A net with several members (one per piece) is all its members.
fn update_entries(
    marks: &[Violation],
    victim: Option<usize>,
    ids: &[u32],
    live: &[bool],
    tries: &[u32],
    checking: Option<usize>,
) -> Vec<Entry> {
    let net_of = |o: Option<Owner>| match o {
        Some(Owner::Net(id)) => Some(id),
        _ => None,
    };
    let members = |id: u32| ids.iter().enumerate().filter(move |&(_, &n)| n == id);
    let movable = |id: Option<u32>| id.is_some_and(|id| members(id).any(|(j, _)| live[j]));
    let (mut routes, mut checks): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
    for m in marks {
        let (v, a) = match victim {
            Some(x) => {
                let me = ids[x];
                let other = m
                    .owners
                    .into_iter()
                    .map(net_of)
                    .find(|&o| o.is_some_and(|o| o != me))
                    .flatten();
                (Some(me), other)
            }
            None => (net_of(m.owners[0]), net_of(m.owners[1])),
        };
        if movable(a) {
            let a = a.unwrap_or_default();
            if !routes.contains(&a) {
                routes.push(a);
            }
            if let Some(v) = v
                && members(v).next().is_some()
                && !checks.contains(&v)
            {
                checks.push(v);
            }
        } else {
            for o in [v, a] {
                if movable(o)
                    && let Some(o) = o
                    && !routes.contains(&o)
                {
                    routes.push(o);
                }
            }
            // The owners that stay are checked only when some net is routed (`hasRerouteNet`).
            for o in [v, a].into_iter().flatten() {
                if !movable(Some(o))
                    && [v, a].iter().flatten().any(|&r| movable(Some(r)))
                    && members(o).next().is_some()
                    && !checks.contains(&o)
                {
                    checks.push(o);
                }
            }
        }
    }
    let entry = |j: usize, route: bool| Entry {
        net: j,
        route,
        stamp: if route { tries[j] } else { 0 },
        checking,
    };
    let r: Vec<Entry> = routes
        .iter()
        .flat_map(|&id| {
            members(id)
                .filter(|&(j, _)| live[j])
                .map(|(j, _)| entry(j, true))
        })
        .collect();
    let c: Vec<Entry> = checks
        .iter()
        .flat_map(|&id| members(id).map(|(j, _)| entry(j, false)))
        .collect();
    let mut out = batch(r, ids);
    out.extend(batch(c, ids));
    out
}

/// Whether an entry is skipped in a `Drc` row because the net and the net that made the entry were
/// both checked clean after the last reroute (`obj_gc_version` of the reference): `seen` holds per
/// net the version of the clip and the violations of the net at its last check.
fn skip_clean(mode: RipUp, e: &Entry, seen: &[Option<(u32, usize)>], version: u32) -> bool {
    mode == RipUp::Drc
        && e.checking
            .is_some_and(|c| seen[e.net] == Some((version, 0)) && seen[c] == Some((version, 0)))
}

/// The order in which the nets that start empty are routed: first the nets of the markers in the
/// order of the markers (only in `NearDrc`; `marked` lists them), then by the number of pins in the
/// clip, the area of the box of the pins and the id (`mazeIterInit_sortRerouteNets` of the
/// reference). `pins` holds per net its pin count and the box of its pins.
fn empty_order(
    nets: &[usize],
    marked: &[usize],
    pins: &[(usize, Option<Rect>)],
    ids: &[u32],
) -> Vec<usize> {
    let rank = |i: usize| marked.iter().position(|&m| m == i).unwrap_or(usize::MAX);
    let area = |i: usize| {
        pins[i].1.map_or(0, |r| {
            i64::from(r.hi.x - r.lo.x) * i64::from(r.hi.y - r.lo.y)
        })
    };
    let mut order = nets.to_vec();
    order.sort_by_key(|&i| (rank(i), pins[i].0, area(i), ids[i]));
    order
}

/// The per-net queue of a clip; see [`route_plans`]. `members` are the nets with metal in the
/// clip, `live` says which of them a search may route again, `context` the shapes around the
/// clip (the engine holds the metal of the members besides). The queue starts with the members of the mode of `row` that are live: `Drc` those that
/// own a violation of the clip (with `all` false, a violation of `area`), the others (`NearDrc`,
/// `All`) those that start empty. The graph of `router` holds the marks of the context only (the
/// marks of the members are added here). A member is routed at most `limit` times (`limit` 0
/// routes none). Memory: the clone of `base` held by `router`, and the engine of the context and
/// the members' metal, with the dead shapes of the edits (at most `limit` x 2 x the members'
/// metal, since each try adds a new shape set and retires an old one).
///
/// The violations are counted over `area`, the clip grown by the distance within which a
/// violation counts for a clip: metal reaches past the clip's edge, and a clash with a shape just
/// outside it is the clip's. The grown areas of two clips of one colour may overlap in a strip; a
/// clash there is counted by both, which is harmless: each keeps or refuses its own clip by its
/// own count. A clip without a violation at its start does nothing, except with `every` (the
/// first iteration of the repair), where its count at the start is 1, as in the reference.
///
/// The clip keeps its final state: it is written back when `strategy::written_back` says its
/// count is no worse than at the start. Else it goes back to its best state, the first with the
/// fewest violations while every member has its metal in the clip, when that has fewer than the
/// start (a departure from the reference, which drops the work of such a clip), and is refused
/// without one. Going back costs the members routed after the best state. With `first` (the first
/// iteration of the reference, which has no old metal to go back to) it is written back whatever
/// it ends with.
#[allow(clippy::too_many_arguments, reason = "the inputs of one window")]
pub(super) fn run_queue(
    kit: &Kit<'_>,
    input: &DetailedInput,
    w: &RWin,
    router: &mut Router<'_>,
    search: &mut Search,
    members: &[Member<'_>],
    live: &[bool],
    context: (std::sync::Arc<sc_drc::Tech>, sc_drc::Scope, Vec<Shape>),
    base: &Marks,
    every: bool,
    all: bool,
    first: bool,
    limit: u32,
    row: &Row,
    area: Rect,
) -> Window {
    let none: Vec<Routed> = vec![None; members.len()];
    let reach = gap(kit) + kit.tech.max_halo();
    let mut extra = zero_extra(&router.graph);
    // The engine of the shapes around the window and the metal of the members inside it.
    let ids: Vec<u32> = members
        .iter()
        .map(|p| input.nets[p.net as usize].id)
        .collect();
    let (tech, scope, mut shapes) = context;
    let mut mine: Vec<Vec<u32>> = Vec::with_capacity(members.len());
    // The access vias of a live member that starts empty stay in the engine, where the check of
    // a point a search ends at sees them, until the member is routed.
    let mut kept_acc: Vec<Vec<u32>> = vec![Vec::new(); members.len()];
    for (k, (p, &id)) in members.iter().zip(&ids).enumerate() {
        let first = shapes.len() as u32;
        if p.empty && live[k] {
            let mut rest = p.vias.clone();
            let mut acc: Vec<RoutedVia> = Vec::new();
            for (_, t) in &p.access {
                if let Some(v) = t.via
                    && let Some(at) = rest.iter().position(|x| x.via == v && x.at == t.at)
                {
                    acc.push(rest.remove(at));
                }
            }
            shapes.extend(shapes_of(kit, input, id, &p.wires, &rest));
            mine.push((first..shapes.len() as u32).collect());
            let second = shapes.len() as u32;
            shapes.extend(shapes_of(kit, input, id, &[], &acc));
            kept_acc[k] = (second..shapes.len() as u32).collect();
        } else {
            shapes.extend(shapes_of(kit, input, id, &p.wires, &p.vias));
            mine.push((first..shapes.len() as u32).collect());
        }
    }
    let Ok((mut local, _)) = Engine::build_in(tech, shapes, scope, Some(grown(w.rect, reach)))
    else {
        return (none, 0, false, 0, 0, ClipStat::default());
    };
    let t0 = lap();
    let before = clip_violations(&local, area);
    search.ctr.check_ns += ns_since(t0);
    // A marker is in the queue of the clip when its rectangle meets the route box, or a shape of
    // one of its owners that meets the marker does (`route_queue_update_from_marker` of the
    // reference: the aggressors and victims of a marker count as the marker does).
    let in_box: Vec<bool> = before
        .iter()
        .map(|v| {
            touches(w.rect, v.rect)
                || local.shapes_in(v.layer, v.rect).into_iter().any(|id| {
                    let sh = &local.shapes[id as usize];
                    v.owners.contains(&Some(sh.owner)) && touches(w.rect, sh.rect)
                })
        })
        .collect();
    let init = if before.is_empty() && every {
        1
    } else {
        before.len()
    };
    // Edits add index items that every query reads one by one: the index is built again once
    // they are a fraction of the built ones.
    let built = local.index.all().count();
    let compact = |local: &mut Engine| {
        if local.index.added() > 64.max(built / 8) && local.compact().is_err() {
            return false;
        }
        true
    };
    if init == 0 {
        return (none, 0, false, 0, 0, ClipStat::default());
    }
    // The queue holds the members of the mode of the row: the owners of the violations of the
    // clip (a violation that meets its rectangle, with `all`) in `Drc`, the members that start
    // empty in the others; the other members come when a violation names them.
    let owns = |i: usize| -> bool {
        before
            .iter()
            .zip(&in_box)
            .any(|(v, &near)| v.owners.contains(&Some(Owner::Net(ids[i]))) && (!all || near))
    };
    let order: Vec<usize> = (0..members.len())
        .filter(|&i| {
            live[i]
                && match row.mode {
                    RipUp::Drc => owns(i),
                    RipUp::NearDrc | RipUp::All => members[i].empty,
                }
        })
        .collect();
    // The owners of the violations are routed in the order of the nets; the nets that start empty
    // as `empty_order` has it, those that own a violation of the clip first in `NearDrc`.
    let order: Vec<usize> = match row.mode {
        RipUp::Drc => {
            let mut o = order;
            o.sort_by_key(|&i| ids[i]);
            o
        }
        RipUp::NearDrc | RipUp::All => {
            let pins: Vec<(usize, Option<Rect>)> = members
                .iter()
                .map(|m| {
                    let boxes = m.points.iter().map(|t| Rect { lo: t.1, hi: t.1 });
                    (m.terms.len(), hull(boxes, 0))
                })
                .collect();
            let mut marked: Vec<usize> = Vec::new();
            if row.mode == RipUp::NearDrc {
                for v in before.iter().zip(&in_box).filter(|x| *x.1).map(|x| x.0) {
                    for (j, &id) in ids.iter().enumerate() {
                        if v.owners.contains(&Some(Owner::Net(id))) && !marked.contains(&j) {
                            marked.push(j);
                        }
                    }
                }
            }
            empty_order(&order, &marked, &pins, &ids)
        }
    };
    let mut viol: Vec<Violation> = before.clone();
    // An empty start is empty in the checker too: the old metal of every live member that starts
    // empty leaves the engine and each member goes back in at its first try (or with its old
    // metal when its search fails), so the shapes of members not routed yet are no obstacle, no
    // short and no marker.
    let mut present = vec![true; members.len()];
    if (0..members.len()).any(|i| live[i] && members[i].empty) {
        let floor = (kit.xs[1] - kit.xs[0]) / 4;
        let t0 = lap();
        for i in (0..members.len()).filter(|&i| live[i] && members[i].empty) {
            let (_, _) = edit_with_parts(&mut local, &mine[i], &[], floor, area);
            mine[i] = Vec::new();
            present[i] = false;
        }
        let compacted = compact(&mut local);
        search.ctr.marks_ns += ns_since(t0);
        if !compacted {
            return (none, 0, false, 0, 0, ClipStat::default());
        }
        let t0 = lap();
        viol = clip_violations(&local, area);
        search.ctr.check_ns += ns_since(t0);
    }
    let mut tries = vec![0u32; members.len()];
    let mut queue: std::collections::VecDeque<Entry> = if row.mode == RipUp::Drc {
        // The markers of the clip make its first entries.
        let marks: Vec<Violation> = before
            .iter()
            .zip(&in_box)
            .filter(|x| !all || *x.1)
            .map(|x| *x.0)
            .collect();
        update_entries(&marks, None, &ids, live, &vec![0; members.len()], None).into()
    } else {
        order
            .into_iter()
            .map(|net| Entry {
                net,
                route: true,
                stamp: 0,
                checking: None,
            })
            .collect()
    };
    // The version of the clip (it rises with every route) and per net the version and the count
    // of its violations at its last check.
    let mut version = 1u32;
    let mut seen: Vec<Option<(u32, usize)>> = vec![None; members.len()];
    // The members whose metal is an obstacle of the others: all, unless the clip starts empty.
    let mut placed = initial_placed(&members.iter().map(|m| m.empty).collect::<Vec<_>>(), live);
    let mut current: Vec<(Vec<RoutedWire>, Vec<RoutedVia>)> = members
        .iter()
        .map(|p| {
            // The vias are kept sorted, so a new route compares without a copy.
            let mut vias = p.vias.clone();
            vias.sort_unstable();
            (p.wires.clone(), vias)
        })
        .collect();
    let mut access: Vec<Vec<(u32, Terminal)>> = members.iter().map(|p| p.access.clone()).collect();
    let mut changed = vec![false; members.len()];
    // The markers the clip starts with: the violations in its area, on the metal that is there.
    {
        let ms: Vec<Marker> = before
            .iter()
            .flat_map(|x| markers_of(kit.tech, x))
            .collect();
        let t0 = lap();
        mark_objects(
            kit,
            input,
            &router.graph,
            &mut extra,
            &ms,
            &current,
            &ids,
            w.rect,
        );
        search.ctr.marks_ns += ns_since(t0);
    }
    let mut searches = 0u64;
    let mut failed = 0u64;
    // The marks of the graph: the base and the members but the one searched.
    let mut clip_marks = ClipMarks::new(members.len());
    // The best state on the way: the fewest violations with every member in the clip, below the
    // count at the start, and what the members routed after it had in it.
    let mut best: Option<usize> = None;
    let mut since: std::collections::BTreeMap<usize, Before> = std::collections::BTreeMap::new();
    while let Some(entry) = queue.pop_front() {
        if search.aborted() {
            // A cancel ended a search: the clip is dropped with its iteration.
            break;
        }
        let i = entry.net;
        if !entry.route {
            // A check: the violations of the net now, if the clip did not change since the last
            // check of the net; their owners are queued and they are markers.
            if seen[i].is_some_and(|x| x.0 == version) {
                continue;
            }
            let marks: Vec<Violation> = viol
                .iter()
                .filter(|x| x.owners.contains(&Some(Owner::Net(ids[i]))))
                .copied()
                .collect();
            seen[i] = Some((version, marks.len()));
            let fresh: Vec<Marker> = marks.iter().flat_map(|x| markers_of(kit.tech, x)).collect();
            queue.extend(update_entries(&marks, Some(i), &ids, live, &tries, Some(i)));
            let t0 = lap();
            mark_objects(
                kit,
                input,
                &router.graph,
                &mut extra,
                &fresh,
                &current,
                &ids,
                w.rect,
            );
            search.ctr.marks_ns += ns_since(t0);
            continue;
        }
        if entry.stamp != tries[i]
            || tries[i] >= limit
            || skip_clean(row.mode, &entry, &seen, version)
        {
            continue;
        }
        tries[i] += 1;
        if !placed[i] {
            placed[i] = true;
            clip_marks.changed(i);
        }
        let p = &members[i];
        let me = ids[i];
        // The search runs over the whole clip, as the reference searches the graph of its worker.
        let bx = Rect {
            lo: Point {
                x: kit.xs[usize::from(w.lo.0)],
                y: kit.ys[usize::from(w.lo.1)],
            },
            hi: Point {
                x: kit.xs[usize::from(w.hi.0) + 1],
                y: kit.ys[usize::from(w.hi.1) + 1],
            },
        };
        // The marks: the shapes around the window and the current metal of the other members
        // within reach of the box.
        let near = grown(bx, reach);
        // The whole marks, not only those about the box: the extension for the minimum area
        // reads the marks out to the window.
        let t0 = lap();
        clip_marks.leave_out(router, base, &ids, i, &mut |r, j| {
            mark_member(r, &ids, &current, &access, &placed, j, near);
        });
        search.ctr.marks_ns += ns_since(t0);
        #[cfg(test)]
        {
            // The marks equal the full marking: the base and every other member.
            use super::graph::Sink;
            let full = base.clone();
            let mut got = std::mem::replace(&mut router.graph.marks, full);
            mark_others(router, &ids, &current, &access, &placed, i, near);
            std::mem::swap(&mut router.graph.marks, &mut got);
            assert!(
                router.graph.marks.same_cells(&got),
                "the incremental marks of member {i} differ from the full marking"
            );
            router.graph.marks.sink = Sink::Touch;
        }
        // The access vias of the pins it has a set for are part of its metal.
        let access_vias = |now: &[(u32, Terminal)]| -> Vec<RoutedVia> {
            now.iter()
                .filter_map(|(_, t)| t.via.map(|v| RoutedVia { via: v, at: t.at }))
                .collect()
        };
        let mut now = access[i].clone();
        // A net with fewer than two terminals in the window has nothing to connect: its metal
        // inside goes.
        let (wires, mut vias) = if p.terms.len() < 2 {
            (Vec::new(), access_vias(&now))
        } else {
            // The point of a pin now is the one of index 0: an earlier try of this net in the
            // window may have moved it.
            let moved_terms;
            let terms: &[Term] = if access[i].is_empty() {
                &p.terms
            } else {
                let mut t = p.terms.clone();
                at_current(&mut t, &access[i]);
                moved_terms = t;
                &moved_terms
            };
            // The metal the net has in the clip outside this sub-net.
            let has: Vec<RoutedVia> = (0..members.len())
                .filter(|&j| j != i && ids[j] == me && placed[j])
                .flat_map(|j| current[j].1.iter().copied())
                .collect();
            let r = grow_tree(
                router, w.lo, p.net, p.cells, bx, terms, &extra, &has, search,
            );
            searches += r.searches;
            search.ctr.searches_per_route.add(r.searches);
            if r.failed {
                failed += 1;
                if !present[i] {
                    // Its old metal goes back, with its violations as markers for the others,
                    // and the state counts again.
                    let old = shapes_of(kit, input, me, &current[i].0, &current[i].1);
                    let floor = (kit.xs[1] - kit.xs[0]) / 4;
                    let acc = std::mem::take(&mut kept_acc[i]);
                    let t0 = lap();
                    let (n, _) = edit_with_parts(&mut local, &acc, &old, floor, area);
                    mine[i] = n;
                    present[i] = true;
                    let compacted = compact(&mut local);
                    search.ctr.marks_ns += ns_since(t0);
                    if !compacted {
                        return (
                            none,
                            searches,
                            true,
                            failed,
                            most(&tries),
                            ClipStat::default(),
                        );
                    }
                    let t0 = lap();
                    viol = clip_violations(&local, area);
                    search.ctr.check_ns += ns_since(t0);
                    let marks: Vec<Violation> = viol
                        .iter()
                        .filter(|x| x.owners.contains(&Some(Owner::Net(me))))
                        .copied()
                        .collect();
                    let fresh: Vec<Marker> =
                        marks.iter().flat_map(|x| markers_of(kit.tech, x)).collect();
                    let t0 = lap();
                    mark_objects(
                        kit,
                        input,
                        &router.graph,
                        &mut extra,
                        &fresh,
                        &current,
                        &ids,
                        w.rect,
                    );
                    search.ctr.marks_ns += ns_since(t0);
                    queue.extend(update_entries(&marks, Some(i), &ids, live, &tries, Some(i)));
                }
                continue;
            }
            for &(pin, t) in &r.picked {
                if let Some(e) = now.iter_mut().find(|e| e.0 == pin) {
                    e.1 = t;
                }
            }
            let (mut wires, mut vias) = (r.wires, r.vias);
            vias.extend(access_vias(&now));
            let pins: Vec<u32> = p.points.iter().filter_map(|x| x.2).collect();
            let fixed: Vec<(u8, Point)> = p
                .points
                .iter()
                .filter(|x| x.2.is_none())
                .map(|x| (x.0, x.1))
                .collect();
            fix_line_ends(
                router,
                &input.nets[p.net as usize],
                &pins,
                &now,
                &mut wires,
                &vias,
            );
            fix_min_area(
                router,
                &input.nets[p.net as usize],
                &pins,
                &now,
                &fixed,
                &mut wires,
                &vias,
            );
            (wires, vias)
        };
        vias.sort_unstable();
        let mut wires = wires;
        // A route that did not change keeps its metal, but its corner spacing violations still
        // get a patch (the reference patches after every routed net, changed or not); the
        // patch is kept only when the parts around it hold no more violations. Without a patch
        // the net is checked as it is: the reference checks, decays the markers and updates the
        // queue after every route, changed or not.
        let mut patch_only = false;
        let mut same: Option<Vec<Violation>> = None;
        if present[i] && wires == current[i].0 && vias == current[i].1 {
            let now = shapes_of(kit, input, me, &wires, &vias);
            let mut patches = corner_patches(kit, &viol, me, &now, &wires);
            patches.extend(enclosure_patches(
                kit, input, &viol, me, &vias, &wires, w.rect,
            ));
            let only = &input.nets[p.net as usize].via_only;
            patches.retain(|x| patch_ok(kit, input, only, x, &vias));
            if patches.is_empty() {
                same = Some(
                    viol.iter()
                        .filter(|x| x.owners.contains(&Some(Owner::Net(me))))
                        .copied()
                        .collect(),
                );
            } else {
                wires.extend(patches);
                patch_only = true;
            }
        }
        let out = if let Some(now) = same.clone() {
            Tried {
                now,
                kept: true,
                edit_ns: 0,
                check_ns: 0,
            }
        } else {
            let news = shapes_of(kit, input, me, &wires, &vias);
            let old = shapes_of(kit, input, me, &current[i].0, &current[i].1);
            let floor = (kit.xs[1] - kit.xs[0]) / 4;
            if !present[i] {
                // The access vias it kept in the engine are replaced with the rest of its metal.
                mine[i] = std::mem::take(&mut kept_acc[i]);
            }
            let Some(mut out) = try_edit(
                &mut local,
                &mut mine[i],
                &news,
                &old,
                &mut viol,
                floor,
                area,
                !patch_only,
                &compact,
            ) else {
                // The engine is in an unknown state: the window gives no result.
                return (
                    none,
                    searches,
                    true,
                    failed,
                    most(&tries),
                    ClipStat::default(),
                );
            };
            search.ctr.marks_ns += out.edit_ns;
            search.ctr.check_ns += out.check_ns;
            // The corner spacing violations of the new metal get a patch (a wire past the other
            // shape), which stays when the parts around it hold no more violations.
            if out.kept && !patch_only {
                let mut patches = corner_patches(kit, &out.now, me, &news, &wires);
                patches.extend(enclosure_patches(
                    kit, input, &out.now, me, &vias, &wires, w.rect,
                ));
                let only = &input.nets[p.net as usize].via_only;
                patches.retain(|x| patch_ok(kit, input, only, x, &vias));
                if !patches.is_empty() {
                    let mut more = wires.clone();
                    more.extend(patches);
                    let grown_shapes = shapes_of(kit, input, me, &more, &vias);
                    let Some(second) = try_edit(
                        &mut local,
                        &mut mine[i],
                        &grown_shapes,
                        &news,
                        &mut viol,
                        floor,
                        area,
                        false,
                        &compact,
                    ) else {
                        return (
                            none,
                            searches,
                            true,
                            failed,
                            most(&tries),
                            ClipStat::default(),
                        );
                    };
                    search.ctr.marks_ns += second.edit_ns;
                    search.ctr.check_ns += second.check_ns;
                    if second.kept {
                        wires = more;
                        out = second;
                    }
                }
            }
            out
        };
        // The violations at the new metal are more markers for the later searches, kept or not.
        let marks: Vec<Violation> = out
            .now
            .iter()
            .filter(|x| x.owners.contains(&Some(Owner::Net(me))))
            .copied()
            .collect();
        let fresh: Vec<Marker> = marks.iter().flat_map(|x| markers_of(kit.tech, x)).collect();
        // The prices of the clip decay after every reroute (`TritonRoute-WXL` Alg. 12).
        let t0 = lap();
        decay(&mut extra, row.decay as f32);
        search.ctr.marks_ns += ns_since(t0);
        if out.kept && same.is_none() {
            present[i] = true;
            let metal = std::mem::replace(&mut current[i], (wires, vias));
            let points = std::mem::replace(&mut access[i], now);
            if best.is_some() {
                since.entry(i).or_insert((metal, points, changed[i]));
            }
            changed[i] = true;
            clip_marks.changed(i);
            if viol.len() < best.unwrap_or(init) && present.iter().all(|&p| p) {
                best = Some(viol.len());
                since.clear();
            }
        }
        let t0 = lap();
        mark_objects(
            kit,
            input,
            &router.graph,
            &mut extra,
            &fresh,
            &current,
            &ids,
            w.rect,
        );
        search.ctr.marks_ns += ns_since(t0);
        // The route is a new version of the clip; the check of the net found its violations.
        version += 1;
        seen[i] = Some((version, marks.len()));
        if out.kept {
            queue.extend(update_entries(&marks, Some(i), &ids, live, &tries, Some(i)));
        }
    }
    // A member whose try never came (or failed in the end) has its old metal in the engine.
    {
        let floor = (kit.xs[1] - kit.xs[0]) / 4;
        for i in 0..members.len() {
            if !present[i] {
                let old = shapes_of(kit, input, ids[i], &current[i].0, &current[i].1);
                let acc = std::mem::take(&mut kept_acc[i]);
                let t0 = lap();
                let (n, _) = edit_with_parts(&mut local, &acc, &old, floor, area);
                search.ctr.marks_ns += ns_since(t0);
                mine[i] = n;
                present[i] = true;
            }
        }
    }
    let t0 = lap();
    let after = clip_violations(&local, area).len();
    search.ctr.check_ns += ns_since(t0);
    for &t in tries.iter().filter(|&&t| t > 0) {
        search.ctr.tries.add(u64::from(t));
    }
    let mut stat = ClipStat {
        searched: tries.iter().filter(|&&t| t > 0).count() as u64,
        init,
        after,
        ..ClipStat::default()
    };
    if !first && !strategy::written_back(row, after, init) {
        let Some(count) = best else {
            return (none, searches, true, failed, most(&tries), stat);
        };
        stat.after = count;
        for (i, (metal, points, moved)) in since {
            current[i] = metal;
            access[i] = points;
            changed[i] = moved;
        }
    }
    let out: Vec<Routed> = current
        .into_iter()
        .zip(changed)
        .zip(access)
        .map(|((c, ch), a)| ch.then_some((c.0, c.1, a)))
        .collect();
    (out, searches, false, failed, most(&tries), stat)
}

/// What a member of a clip had in the best state of the clip: its metal, its access points and
/// whether the clip had routed it.
type Before = (Metal, Vec<(u32, Terminal)>, bool);

/// The widths of the layer of a marker within which a net with a shape on that layer starts
/// empty in a `NearDrc` row (`getRipUpNetsFromMarker` of the reference: twice the layer width).
const NEAR_WIDTHS: i32 = 2;

/// The width of library layer `layer`: the wire width of a routing layer, the size of the cut of
/// a cut layer; `None` for a layer the kit does not route on or cut.
fn layer_width(kit: &Kit<'_>, layer: u16) -> Option<i32> {
    if let Some(info) = kit.layers.iter().find(|i| i.lib == layer) {
        return Some(info.width);
    }
    kit.pairs
        .iter()
        .find(|p| p.cut_lib == layer)
        .map(|p| p.cut.hi.x - p.cut.lo.x)
}

/// The nets of a clip, as (net, owns a violation of the clip, starts empty): every net with metal
/// in the clip is a member. The owners are the nets of the owners of the violations that meet
/// the clip. By the mode of the row: in `Drc` none starts empty; in `NearDrc` those with a shape
/// on the layer of a violation within `NEAR_WIDTHS` widths of it; in `All` every one. By net
/// index, sorted.
fn ripped_of(
    kit: &Kit<'_>,
    layout: &Store,
    w: &RWin,
    viols: &[Violation],
    index_of: &impl Fn(u32) -> Option<u32>,
    mode: RipUp,
) -> Vec<(u32, bool, bool)> {
    let mut nets: Vec<u32> = Vec::new();
    let add = |o: Owner, nets: &mut Vec<u32>| {
        if let Owner::Net(id) = o
            && let Some(k) = index_of(id)
        {
            nets.push(k);
        }
    };
    for &v in &w.viols {
        for o in viols[v as usize].owners.into_iter().flatten() {
            add(o, &mut nets);
        }
    }
    let mut owners = nets.clone();
    owners.sort_unstable();
    owners.dedup();
    // The polygons of the clip, whole, from the shapes around it.
    if let Ok(engine) = layout.local_engine(w.rect) {
        for info in &kit.layers {
            for (p, _, _) in engine.maxrects(info.lib, w.rect) {
                add(engine.polys[p as usize].owner, &mut nets);
            }
        }
    }
    let mut empty: Vec<u32> = Vec::new();
    match mode {
        RipUp::Drc => {}
        RipUp::All => empty.clone_from(&nets),
        RipUp::NearDrc => {
            for &v in &w.viols {
                let x = viols[v as usize];
                let Some(width) = layer_width(kit, x.layer) else {
                    continue;
                };
                let q = grown(x.rect, NEAR_WIDTHS * width);
                for id in layout.ids_on(x.layer, q) {
                    add(layout.shapes()[id as usize].owner, &mut empty);
                }
            }
        }
    }
    empty.sort_unstable();
    empty.dedup();
    nets.sort_unstable();
    nets.dedup();
    nets.into_iter()
        .map(|n| {
            (
                n,
                owners.binary_search(&n).is_ok(),
                empty.binary_search(&n).is_ok(),
            )
        })
        .collect()
}

/// The wire length of the routes in DBU by layer, kept with the store. It counts the metal of a
/// net once where its wires lie over one another (the length of the union, as the stored wiring
/// has it after the wires are cut at the junctions), so a net whose wires changed is marked
/// (`touch`) and its length is taken again from its wires at `flush`: edit-sized work.
struct WireBy {
    by: Vec<u64>,
    /// The length of each net per layer, as of the last flush (`nets * layers`).
    per_net: Vec<u64>,
    dirty: Vec<u32>,
}

impl WireBy {
    fn new(nets: usize, layers: usize) -> Self {
        Self {
            by: vec![0; layers],
            per_net: vec![0; nets * layers],
            dirty: Vec::new(),
        }
    }

    fn touch(&mut self, net: u32) {
        self.dirty.push(net);
    }

    /// Takes the length of every marked net again from its wires.
    fn flush(&mut self, store: &[NetGeom]) {
        let layers = self.by.len();
        self.dirty.sort_unstable();
        self.dirty.dedup();
        for &net in &self.dirty {
            let now = union_by_layer(&store[net as usize].wires, layers);
            let old = &mut self.per_net[net as usize * layers..(net as usize + 1) * layers];
            for l in 0..layers {
                self.by[l] = self.by[l] - old[l] + now[l];
                old[l] = now[l];
            }
        }
        self.dirty.clear();
    }

    fn total(&self) -> u64 {
        self.by.iter().sum()
    }
}

/// The length of the union of the wires of a net per layer: runs on one line that overlap or
/// touch count once.
fn union_by_layer(wires: &[(RoutedWire, u32)], layers: usize) -> Vec<u64> {
    let mut out = vec![0u64; layers];
    // (layer, vertical, line, from, to)
    let mut runs: Vec<(u8, bool, i32, i32, i32)> = Vec::with_capacity(wires.len());
    for (w, _) in wires {
        if w.a.x == w.b.x {
            runs.push((w.layer, true, w.a.x, w.a.y.min(w.b.y), w.a.y.max(w.b.y)));
        } else if w.a.y == w.b.y {
            runs.push((w.layer, false, w.a.y, w.a.x.min(w.b.x), w.a.x.max(w.b.x)));
        } else {
            out[usize::from(w.layer)] += wire_len(w);
        }
    }
    runs.sort_unstable();
    let mut k = 0;
    while k < runs.len() {
        let (l, v, line, from, mut to) = runs[k];
        let mut j = k + 1;
        while j < runs.len()
            && runs[j].0 == l
            && runs[j].1 == v
            && runs[j].2 == line
            && runs[j].3 <= to
        {
            to = to.max(runs[j].4);
            j += 1;
        }
        out[usize::from(l)] += u64::from(to.abs_diff(from));
        k = j;
    }
    out
}

/// The vias of the routes by the routing layer below their cut, kept with the store.
struct ViaBy {
    by: Vec<u64>,
    /// The routing layer below the cut, per via of the input.
    bottom: Vec<usize>,
}

impl ViaBy {
    fn new(input: &DetailedInput) -> Self {
        let bottom = input
            .vias
            .iter()
            .map(|v| {
                input
                    .layers
                    .iter()
                    .position(|l| l.lib == v.bottom)
                    .unwrap_or(0)
            })
            .collect();
        Self {
            by: vec![0; input.layers.len()],
            bottom,
        }
    }

    fn add(&mut self, v: &RoutedVia) {
        self.by[self.bottom[v.via as usize]] += 1;
    }

    fn sub(&mut self, v: &RoutedVia) {
        self.by[self.bottom[v.via as usize]] -= 1;
    }

    fn total(&self) -> u64 {
        self.by.iter().sum()
    }
}

/// The row of an iteration and the layer detail, from the counts it has.
#[allow(
    clippy::cast_precision_loss,
    reason = "counts and lengths for reporting"
)]
fn send_row(
    (live, units, track): (&Live, &RowUnits, &Track),
    limit: u32,
    it: &RepairIter,
    wire: &[u64],
) {
    let kind = route_detailed_iter();
    let c = classes(&it.rules);
    let mut v = vec![it.ripped as f64, it.violations as f64];
    v.extend(c.iter().map(|&n| n as f64));
    v.push(units.um(it.wire_dbu as f64));
    v.push(it.vias as f64);
    track.row(live, kind, (it.iteration, limit), &v);
    let labels = units.labels(wire.len());
    let by: Vec<f64> = wire[..labels.len()]
        .iter()
        .map(|&d| units.um(d as f64))
        .collect();
    live.detail(kind, it.iteration, Some(&labels), &by);
}

/// What an ECO start gives the repair (`eco.rs`).
pub(super) struct EcoCarry {
    /// The nets row 0 routes; the others keep their metal.
    pub changed: Vec<bool>,
    /// The violations the design had before the change: the repair ends when no changed net is
    /// open and no more are left.
    pub allowed: u64,
    /// The nets that keep their metal and join an open pin to it in row 0.
    pub local: Vec<bool>,
    /// Per net of `local` its open pins.
    pub open: Vec<Vec<u32>>,
    /// The terminals of the nets whose pins end at other points than the first (empty for the
    /// others).
    pub terms: Vec<Vec<Terminal>>,
}

/// What the repair takes from and gives to saved rows: the state to go on from, and the call that
/// takes the state after each finished row.
#[derive(Default)]
pub(super) struct Carry<'a> {
    pub resume: Option<Carried>,
    /// An ECO: the nets row 0 routes and the points the other nets end their pins at.
    pub eco: Option<EcoCarry>,
    #[allow(clippy::type_complexity, reason = "one callback")]
    pub save: Option<&'a mut dyn FnMut(&Carried) -> Result<(), Diagnostic>>,
}

/// The state the repair works on.
pub(super) struct Repair<'a> {
    pub live: &'a Live,
    pub rows: &'a RowUnits,
    pub kit: &'a Kit<'a>,
    /// The input after the windows: the terminals at the points the first pass chose.
    pub input: &'a DetailedInput,
    /// The input with the sets of points per pin (`DetailedNet::alts`).
    pub sets: &'a DetailedInput,
    pub guides: &'a [NetGuide],
    /// The wires of track assignment: the metal row 0 starts from.
    pub ta: &'a [crate::ta::TaWire],
    pub options: &'a DetailedOptions,
}

impl Repair<'_> {
    /// Builds the engine over the fixed shapes of `fixed` and the routes, runs the iterations and
    /// returns the routes kept, the terminals of the nets whose pins moved (empty for the others)
    /// and the report. With `repair_access` the vias of the pins that have a set of points are in
    /// `routes` and not in `fixed`.
    ///
    /// A cancel after the first iteration ended is no error: the report stops with
    /// [`RepairStop::Cancelled`] and the best state is returned.
    ///
    /// # Errors
    /// `KRN0003` when `job` is cancelled before the first iteration ended; the errors of the
    /// engine build.
    #[allow(
        clippy::too_many_arguments,
        reason = "the inputs of the repair, its two callbacks and the saved rows"
    )]
    pub(super) fn run(
        &self,
        tech: &Arc<Tech>,
        fixed: Vec<Shape>,
        routes: Vec<RoutedNet>,
        job: &Job,
        phases: &Phased,
        on_iter: &mut dyn FnMut(&IterDone<'_>),
        carry: &mut Carry<'_>,
    ) -> Result<Repaired, Diagnostic> {
        let track = Track::default();
        let r = self.run_rows(tech, fixed, routes, job, phases, &track, on_iter, carry);
        if r.is_err() {
            track.stop(self.live, route_detailed_iter(), "failed");
        }
        r
    }

    /// [`Self::run`] with the rows of `track`: row 0 is iteration 0, each iteration
    /// sends its row and the wire by layer from the totals the store keeps, and the way out of
    /// the loop is the stop. Rows go out from the loop on one thread, in iteration order; the
    /// per-layer totals cost one add per wire that changes.
    #[allow(
        clippy::too_many_arguments,
        reason = "the inputs of the repair and its two outputs, the rows and the callback"
    )]
    fn run_rows(
        &self,
        tech: &Arc<Tech>,
        fixed: Vec<Shape>,
        routes: Vec<RoutedNet>,
        job: &Job,
        phases: &Phased,
        track: &Track,
        on_iter: &mut dyn FnMut(&IterDone<'_>),
        carry: &mut Carry<'_>,
    ) -> Result<Repaired, Diagnostic> {
        let (kit, input, o) = (self.kit, self.input, self.options);
        let resumed = carry.resume.take();
        let eco = carry.eco.take();
        let on = o.access_points && o.repair_access;
        // The terminals of the nets whose pins moved, now and in the best state.
        let terms_of = |l: &[Vec<saved::T>]| -> Vec<Vec<Terminal>> {
            l.iter()
                .map(|ts| ts.iter().map(saved::terminal).collect())
                .collect()
        };
        let mut cur_terms: Vec<Vec<Terminal>> = match (&resumed, &eco) {
            (Some(c), _) => terms_of(&c.terms),
            (None, Some(e)) => e.terms.clone(),
            (None, None) => vec![Vec::new(); input.nets.len()],
        };
        let mut best_terms: Vec<Vec<Terminal>> = match (&resumed, &eco) {
            (Some(c), _) => terms_of(&c.best_terms),
            (None, Some(e)) => e.terms.clone(),
            (None, None) => vec![Vec::new(); input.nets.len()],
        };
        let mut report = RepairReport::default();
        // The engine of the fixed shapes and the routes.
        let mut shapes: Vec<Shape> = fixed;
        let fixed_len = shapes.len() as u64;
        // The tiles a resume adds, and the fixed shapes to recount the best state over them.
        let saved_tiles: Vec<Rect> = resumed
            .as_ref()
            .map_or_else(Vec::new, |c| c.tiles.iter().map(saved::rect).collect());
        let open_tiles = if resumed.is_some() {
            uncovered(die_of(input), &saved_tiles)
        } else {
            Vec::new()
        };
        let fixed_kept: Vec<Shape> = if open_tiles.is_empty() {
            Vec::new()
        } else {
            shapes.clone()
        };
        let mut store: Vec<NetGeom> = Vec::with_capacity(routes.len());
        let (mut wire_dbu, mut n_vias) = (
            WireBy::new(input.nets.len(), input.layers.len()),
            ViaBy::new(input),
        );
        if let Some(c) = &resumed {
            if c.fixed != fixed_len {
                return Err(Diagnostic::new(
                    crate::codes::SAVED_ROWS,
                    format!(
                        "the saved rows cannot be used: they were made over {} fixed shapes and the design has {fixed_len}",
                        c.fixed
                    ),
                ));
            }
            store = vec![NetGeom::default(); input.nets.len()];
            // The metal in the order of its shapes, as the engine held it.
            for (net, piece) in &c.metal {
                let id = input.nets[*net as usize].id;
                let g = &mut store[*net as usize];
                match piece {
                    Saved::Wire((layer, a, b)) => {
                        let w = RoutedWire {
                            layer: *layer,
                            a: saved::point(*a),
                            b: saved::point(*b),
                        };
                        g.wires.push((w, shapes.len() as u32));
                        shapes.push(wire_shape(kit, &w, id));
                        wire_dbu.touch(*net);
                    }
                    Saved::Via((via, at)) => {
                        let v = RoutedVia {
                            via: *via,
                            at: saved::point(*at),
                        };
                        g.vias.push((v, shapes.len() as u32));
                        via_shapes(input, &v, id, &mut shapes);
                        n_vias.add(&v);
                    }
                }
            }
        }
        let start_routes = if resumed.is_some() {
            &[][..]
        } else {
            &routes[..]
        };
        for (k, r) in start_routes.iter().enumerate() {
            let id = input.nets[k].id;
            let mut g = NetGeom::default();
            for w in &r.wires {
                g.wires.push((*w, shapes.len() as u32));
                shapes.push(wire_shape(kit, w, id));
                wire_dbu.touch(k as u32);
            }
            for v in &r.vias {
                g.vias.push((*v, shapes.len() as u32));
                via_shapes(input, v, id, &mut shapes);
                n_vias.add(v);
            }
            store.push(g);
        }
        job.charge(shapes.len() as u64)?;
        let tech_of_store = Arc::clone(tech);
        let mut built = phases.serial("repair_build", || {
            Store::build(tech_of_store, shapes, sc_drc::Scope::Routed)
        })?;
        let engine = &mut built;
        let (rss, hwm) = super::counters::resident_kib();
        report.rss.push(("repair_built", rss, hwm));
        let tiles = match &resumed {
            // The saved tiles, and tiles for the part of the die they leave open (a file
            // made over a smaller region): the result equals that of a fresh run.
            Some(_) => {
                let mut t = saved_tiles;
                t.extend(open_tiles.iter().copied());
                t
            }
            None => engine.windows_over(
                die_of(input),
                CHECK_PARTS.max(engine.live_shapes() as u64 / CHECK_SHAPES),
            ),
        };
        let mut by_tile: Vec<Vec<Violation>> = {
            let e: &Store = engine;
            phases.map("check", &tiles, |_, t| {
                job.check()?;
                Ok(e.check_window(*t)?.violations)
            })?
        };
        let mut ids: Vec<(u32, u32)> = input
            .nets
            .iter()
            .enumerate()
            .map(|(k, n)| (n.id, k as u32))
            .collect();
        ids.sort_unstable();
        let index_of = |id: u32| {
            ids.binary_search_by_key(&id, |x| x.0)
                .ok()
                .map(|i| ids[i].1)
        };
        let count = |per: [u64; Rule::ALL.len()], k: u32, wire_dbu: u64, n_vias: u64| RepairIter {
            iteration: k,
            rules: Rule::ALL
                .iter()
                .zip(per)
                .filter(|x| x.1 > 0)
                .map(|(r, n)| (*r, n))
                .collect(),
            violations: per.iter().sum(),
            wire_dbu,
            vias: n_vias,
            ..RepairIter::default()
        };
        let mut cur = Violations::new(&by_tile);
        // The row the state is at: the row of the saved file, else none (row 0 is run by this
        // loop from nothing).
        let done = resumed.as_ref().map_or(0, |c| c.row);
        let fresh0 = resumed.is_none();
        if let Some(c) = &resumed {
            // The earlier rows keep their violation counts, so the report indexes like a run
            // from the start.
            report
                .iterations
                .extend(c.history.iter().enumerate().map(|(i, &v)| RepairIter {
                    iteration: i as u32,
                    violations: v,
                    ..RepairIter::default()
                }));
            report.iterations.pop();
        }
        wire_dbu.flush(&store);
        if !fresh0 {
            report
                .iterations
                .push(count(cur.per_rule, done, wire_dbu.total(), n_vias.total()));
        }
        let env = (self.live, self.rows, track);
        if !fresh0 {
            let at = done as usize;
            send_row(env, o.iterations, &report.iterations[at], &wire_dbu.by);
            on_iter(&IterDone {
                iter: &report.iterations[at],
                row: done,
                wire_by: &wire_dbu.by,
                vias_by: &n_vias.by,
                clip_size: 0,
                pops: 0,
                busy_ns: 0,
                wall_ns: 0,
                ctr: &Counters::default(),
            });
        }
        let mut best = match &resumed {
            Some(c) => c.best,
            None if fresh0 => (u64::MAX, 0u32),
            None => (report.iterations[0].violations, 0u32),
        };
        // The routes of the best state; the first pass to begin with.
        let mut best_routes: Vec<RoutedNet> = match &resumed {
            Some(c) => c
                .best_routes
                .iter()
                .map(|(w, v)| RoutedNet {
                    wires: w
                        .iter()
                        .map(|&(layer, a, b)| RoutedWire {
                            layer,
                            a: saved::point(a),
                            b: saved::point(b),
                        })
                        .collect(),
                    vias: v
                        .iter()
                        .map(|&(via, at)| RoutedVia {
                            via,
                            at: saved::point(at),
                        })
                        .collect(),
                })
                .collect(),
            None => routes,
        };
        // The count of the saved best state was made over the saved tiles; with tiles added it is
        // counted again over all of them, so it compares with the rows that follow.
        if resumed.is_some() && !open_tiles.is_empty() {
            let mut sh = fixed_kept;
            for (k, r) in best_routes.iter().enumerate() {
                let id = input.nets[k].id;
                sh.extend(r.wires.iter().map(|w| wire_shape(kit, w, id)));
                for v in &r.vias {
                    via_shapes(input, v, id, &mut sh);
                }
            }
            let e = Store::build(Arc::clone(tech), sh, sc_drc::Scope::Routed)?;
            let lists: Vec<Vec<Violation>> = phases.map("check", &tiles, |_, t| {
                job.check()?;
                Ok(e.check_window(*t)?.violations)
            })?;
            let n: u64 = Violations::new(&lists).per_rule.iter().sum();
            best.0 = if eco.is_some() {
                eco_rank(
                    best.0 & EcoRank::OPEN_MASK,
                    n,
                    eco.as_ref().map_or(0, |e| e.allowed),
                )
            } else {
                n
            };
            if let Some(row) = report.iterations.get_mut(best.1 as usize) {
                row.violations = n;
            }
        }
        let tile_index = TileIndex::new(&tiles);
        // The nets whose metal changed since the best state was copied, sorted and once each.
        let mut changed: Vec<u32> = resumed
            .as_ref()
            .map_or_else(Vec::new, |c| c.changed.clone());
        let halo = kit.tech.max_edit_reach();
        let nx = kit.xs.len() - 1;
        let mut refused_seen: std::collections::BTreeMap<(i32, i32, i32, i32), u64> =
            std::collections::BTreeMap::new();
        report.stop = RepairStop::Iterations;
        let mut flow_state = FlowState::new();
        let mut growth = ClipGrowth::default();
        if let Some(c) = &resumed {
            refused_seen.extend(c.refused.iter().copied());
            growth = ClipGrowth::from_parts(c.growth);
            let last_row = strategy::row_of(c.row).filter(|_| c.row > 0);
            let Some(f) = FlowState::from_parts(c.flow, last_row) else {
                return Err(Diagnostic::new(
                    crate::codes::SAVED_ROWS,
                    "the saved rows cannot be used: the flow state is damaged",
                ));
            };
            flow_state = f;
            report.stop_iteration = c.row;
            report.best = c.best.1;
        }
        let rows_done = if fresh0 { 0 } else { done as usize + 1 };
        report.pops.resize(rows_done, 0);
        report.busy_ns.resize(rows_done, 0);
        report.row_ctr.resize(rows_done, Counters::default());
        let last = o.iterations.min(strategy::ROWS as u32 - 1);
        let first_k = if fresh0 { 0 } else { done + 1 };
        // The counters of the iterations that ended: a cancel takes back what the iteration it
        // stopped had merged.
        let mut search_done = report.search.clone();
        // The rows run in a closure so that a cancel (`KRN0003` from any check of the job inside
        // an iteration) leaves the loop at once and the state of the last iteration that ended
        // is still at hand. Every check of the job is a safe point: the best state is a copy of
        // its own (`take_best`) that only the serial end of an iteration writes, so what a
        // stopped iteration left in the store is never read.
        // The changed nets of an ECO that are open: their metal and pins as the store holds them.
        // They are the nets that lost their metal and those that keep it and have an open pin.
        let changed_nets: Vec<u32> = eco.as_ref().map_or_else(Vec::new, |e| {
            (0..e.changed.len() as u32)
                .filter(|&k| e.changed[k as usize] || e.local[k as usize])
                .collect()
        });
        // The nets rows 0 to 2 route from nothing: the changed nets, and in row 1 the nets that
        // kept their metal and are still open after their window of row 0.
        let mut redo: Vec<bool> = eco.as_ref().map_or_else(Vec::new, |e| e.changed.clone());
        let mut redo_nets: Vec<u32> = (0..redo.len() as u32)
            .filter(|&k| redo[k as usize])
            .collect();
        let mut fell_back: Vec<u32> = Vec::new();
        let allowed: u64 = eco.as_ref().map_or(0, |e| e.allowed);
        let open_changed = |store: &[NetGeom], terms: &[Vec<Terminal>]| -> Vec<u32> {
            craft_kernel::map_range(changed_nets.len(), |i| {
                let k = changed_nets[i] as usize;
                let g = &store[k];
                let mut r = RoutedNet {
                    wires: g.wires.iter().map(|w| w.0).collect(),
                    vias: g.vias.iter().map(|v| v.0).collect(),
                };
                let terminals = terminals_now(terms, input, k);
                for t in terminals {
                    if let Some(v) = t.via {
                        r.vias.push(RoutedVia { via: v, at: t.at });
                    }
                }
                r.vias.sort_unstable();
                r.vias.dedup();
                super::split_at_junctions(kit, input, &mut r, &[]);
                (!super::connected(kit, input, terminals, &r)).then_some(k as u32)
            })
            .into_iter()
            .flatten()
            .collect()
        };
        // The changed nets still open after the last row (all of them before row 0).
        let mut eco_open: Vec<u32> = changed_nets.clone();
        let rows_run = (|| -> Result<(), Diagnostic> {
            for k in first_k..=last {
                search_done.clone_from(&report.search);
                let Some(row) = strategy::row_of(k) else {
                    break;
                };
                // The stall rule reads the counts of the rows before this one, which a resumed
                // run has from its file, so it stops at the row of the run that saved it.
                let counts: Vec<u64> = report.iterations.iter().map(|i| i.violations).collect();
                if let Some(s) = super::stall::check(&counts, &o.stall) {
                    report.stop = RepairStop::Stall;
                    report.stall = Some(s);
                    break;
                }
                #[allow(
                    clippy::disallowed_methods,
                    reason = "the wall time of an iteration goes to a metric and never to a result"
                )]
                let started = std::time::Instant::now();
                let viols: &[Violation] = &cur.list;
                // An ECO routes only the changed nets in rows 0, 1 and 2, as the reference does
                // with existing routes (`RipUpMode::INCR`: only nets without initial routing are
                // queued, from nothing). A departure: the reference rips them clip by clip from
                // the routes inside the clip and only after an iteration left markers; here the
                // changed nets lose all their metal and the clips of their guides route them as
                // in row 0, also when a changed net is open and no violation is left.
                let eco_incr = eco.is_some() && (k == 1 || k == 2);
                if k == 2
                    && let Some(e) = &eco
                {
                    // A net that kept its metal and is still open after its windows of rows 0
                    // and 1 falls back to the way of a net with no metal, from this row on.
                    for &n in &eco_open {
                        if e.local[n as usize] && !redo[n as usize] {
                            redo[n as usize] = true;
                            fell_back.push(n);
                        }
                    }
                    redo_nets = (0..redo.len() as u32)
                        .filter(|&q| redo[q as usize])
                        .collect();
                }
                let first_row = k == 0 || eco_incr;
                if viols.is_empty() && !first_row {
                    report.stop = if eco_open.is_empty() {
                        RepairStop::Clean
                    } else {
                        RepairStop::Open
                    };
                    break;
                }
                // The clips without a marker run in the first row only.
                let every = first_row;
                // The markers: the violations now, read again at the start of each colour.
                let flow = flow_state.next(viols.len(), row);
                let size = growth.size(row);
                let row_owned = Row { size, ..*row };
                let row = &row_owned;
                let small = matches!(flow, Flow::Guides | Flow::Stubborn);
                let markers = MarkerIndex::new(
                    kit,
                    &craft_kernel::map_range(viols.len(), |i| (viols[i].layer, viols[i].rect)),
                );
                let (mut wins, ids, rows, colours) = match flow {
                    Flow::Skip => (Vec::new(), Vec::new(), Vec::new(), 0),
                    Flow::Optimization => {
                        growth.start();
                        let wins = phases
                            .serial("clips", || clip_windows(kit, row, viols, &markers, every));
                        let colours = wins.iter().map(|w| w.colour + 1).max().unwrap_or(0);
                        let n = wins.len();
                        (wins, (0..n).collect(), vec![*row; n], colours)
                    }
                    Flow::Guides | Flow::Stubborn => phases.serial("clips", || {
                        small_flow_windows(
                            kit,
                            input,
                            self.guides,
                            &store,
                            row,
                            flow,
                            viols,
                            &markers,
                            &index_of,
                        )
                    }),
                };
                let (clip_map, row0_members, ta_metal) = if first_row {
                    let m = initdr::ClipMap::new(&wins);
                    let mut mem = initdr::members(self.guides, &m, wins.len());
                    if let Some(e) = &eco {
                        // Only the nets routed from nothing are members; a clip with none has
                        // nothing to route. In row 0 a net that keeps its metal is a member of
                        // the clips of its open pins, which join them to its metal.
                        for l in &mut mem {
                            l.retain(|&n| redo[n as usize]);
                        }
                        if k <= 1 {
                            // The clips of row 1 start at another offset than those of row 0, so
                            // a pin next to a clip edge gets a window that holds its metal.
                            for (n, open) in e.open.iter().enumerate() {
                                if open.is_empty() || eco_open.binary_search(&(n as u32)).is_err() {
                                    continue;
                                }
                                // A net gets one window per colour: the clips of a colour run in
                                // parallel and each would count on the metal the other one rips.
                                let mut colours: Vec<u32> = Vec::new();
                                for &p in open {
                                    let at = terminals_now(&cur_terms, input, n)[p as usize].at;
                                    let cell = (cell_of(kit.xs, at.x), cell_of(kit.ys, at.y));
                                    if let Some(i) = m.clip_at(cell.0, cell.1)
                                        && !colours.contains(&wins[i].colour)
                                        && let Err(q) = mem[i].binary_search(&(n as u32))
                                    {
                                        colours.push(wins[i].colour);
                                        mem[i].insert(q, n as u32);
                                    }
                                }
                            }
                        }
                        // The wires of track assignment are the metal of the nets routed from
                        // nothing in the row.
                        let wires: Vec<crate::ta::TaWire> = self
                            .ta
                            .iter()
                            .filter(|w| redo[w.net as usize])
                            .copied()
                            .collect();
                        (m, mem, Some(initdr::TaMetal::new(kit, &wires)))
                    } else {
                        (m, mem, Some(initdr::TaMetal::new(kit, self.ta)))
                    }
                } else {
                    (initdr::ClipMap::new(&[]), Vec::new(), None)
                };
                let mut changed_by_flow = false;
                let (mut busy_it, mut pops_it) = (0u64, 0u64);
                let mut row_ctr = Counters::default();
                let mut stat = RepairIter {
                    windows: wins.len() as u64,
                    colours: u64::from(colours),
                    mode: Some(row.mode),
                    flow: flow.name(),
                    ..RepairIter::default()
                };
                job.charge(wins.len() as u64)?;
                let mark = changed.len();
                let mut dirty: Vec<Rect> = Vec::new();
                let mut of_colour: Vec<Vec<u32>> = vec![Vec::new(); colours as usize];
                for (w, win) in wins.iter().enumerate() {
                    of_colour[win.colour as usize].push(w as u32);
                }
                if eco_incr {
                    // The changed nets start again from nothing: all their metal goes, the access
                    // vias of the pins with a set of points stay (as at the start of row 0), and
                    // the clips route them as in row 0.
                    phases.serial("eco_reset", || {
                        let pins = Pins {
                            base: input,
                            sets: self.sets,
                            cur: &[],
                            on,
                        };
                        let mut plans: Vec<Vec<RipPlan>> = Vec::new();
                        for &n in &redo_nets {
                            let g = &store[n as usize];
                            let held = input.held.of(input.nets[n as usize].id);
                            // The pins start at the points the input has them at.
                            cur_terms[n as usize].clear();
                            let access = |v: &RoutedVia| {
                                pins.terminals(n).iter().enumerate().any(|(p, t)| {
                                    pins.has_set(n, p as u32)
                                        && t.via == Some(v.via)
                                        && t.at == v.at
                                })
                            };
                            let mut p = reset_plan(n, g, held, access);
                            if p.remove_wires.is_empty() && p.remove_vias.is_empty() {
                                continue;
                            }
                            p.remove_wires.sort_unstable();
                            p.remove_vias.sort_unstable();
                            plans.push(vec![p]);
                        }
                        rip_edit(
                            kit,
                            input,
                            engine,
                            &mut store,
                            (&mut wire_dbu, &mut n_vias),
                            (&mut changed, &mut dirty),
                            &mut plans,
                            &|_, _, _| true,
                        );
                    });
                }
                for mine in of_colour {
                    if mine.is_empty() {
                        continue;
                    }
                    // The markers of the clips of a colour are the violations as the colours before
                    // it left them (the reference reads the markers of a worker when the worker
                    // starts, after the batches before it were written back).
                    let viols: Vec<Violation> = cur.list.clone();
                    let markers = MarkerIndex::new(
                        kit,
                        &craft_kernel::map_range(viols.len(), |i| (viols[i].layer, viols[i].rect)),
                    );
                    for &w in &mine {
                        let win = &mut wins[w as usize];
                        win.viols = markers
                            .of(nx, win.lo, win.hi)
                            .into_iter()
                            .filter(|&m| touches(win.rect, viols[m as usize].rect))
                            .collect();
                    }
                    let pins = Pins {
                        base: input,
                        sets: self.sets,
                        cur: &cur_terms,
                        on,
                    };
                    // The nets with metal in each window. A net can be ripped in several windows
                    // of a colour: each takes only the metal inside it, and the wires are cut at
                    // the edges of the windows first (`cut_wires`), so no two share a wire.
                    let wanted: Vec<Vec<Wanted>> = if first_row {
                        // Row 0 has no metal to find the members by; `initdr` gives them.
                        vec![Vec::new(); mine.len()]
                    } else {
                        let e: &Store = engine;
                        let st: &[NetGeom] = &store;
                        phases.map("claim", &mine, |_, &w| {
                            job.check()?;
                            let w = &wins[w as usize];
                            // Only a net that has a plan here can claim: `ripped_of` also names the
                            // owners of violations that have no metal in the clip.
                            let mut v = ripped_of(kit, e, w, &viols, &index_of, row.mode);
                            v.retain(|x| meets(&st[x.0 as usize], w.rect));
                            Ok(v)
                        })?
                    };
                    if flow == Flow::Optimization && flows::CONGESTION_ITERATIONS.contains(&k) {
                        // A clip is congested when the nets that cross both of its edges take a
                        // share of the tracks of a layer.
                        let (st, want): (&[NetGeom], &[Vec<Wanted>]) = (&store, &wanted);
                        let below = routing_below(kit);
                        let flags = phases.map("congest", &mine, |i, &w| {
                            let rect = wins[w as usize].rect;
                            let mut c = Vec::new();
                            for x in &want[i] {
                                crossings_of(kit, &st[x.0 as usize], x.0, rect, &mut c);
                            }
                            Ok(flows::congested(&c, &tracks_in(kit, rect), below))
                        })?;
                        for f in flags {
                            growth.note(f);
                        }
                    }
                    // The wires that a clip of the colour meets only in part are cut at the edges of the
                    // clips, so that every wire is inside or outside each clip: the sub-nets of two
                    // clips of one colour then never share a wire.
                    if !first_row {
                        let mut nets: Vec<u32> = wanted.iter().flatten().map(|x| x.0).collect();
                        nets.sort_unstable();
                        nets.dedup();
                        let cut: Vec<Rect> = mine.iter().map(|&w| wins[w as usize].rect).collect();
                        phases.serial("cut", || {
                            cut_wires(kit, input, engine, &mut store, &nets, &cut);
                        });
                    }
                    // The nets that keep their metal in row 0 have it cut at the edges of the clips
                    // too, so that the windows of one colour share no wire.
                    if first_row && eco.is_some() {
                        let mut nets: Vec<u32> = mine
                            .iter()
                            .flat_map(|&w| row0_members[w as usize].iter().copied())
                            .filter(|&n| !redo[n as usize])
                            .collect();
                        nets.sort_unstable();
                        nets.dedup();
                        if !nets.is_empty() {
                            let cut: Vec<Rect> =
                                mine.iter().map(|&w| wins[w as usize].rect).collect();
                            phases.serial("cut", || {
                                cut_wires(kit, input, engine, &mut store, &nets, &cut);
                            });
                        }
                    }
                    // The plans of the nets with metal in the clips, in parallel.
                    let mut plans: Vec<Vec<RipPlan>> = if first_row {
                        let st: &[NetGeom] = &store;
                        let mem = &row0_members;
                        let metal = ta_metal.as_ref();
                        phases.map("rip", &mine, |_, &w| {
                            job.check()?;
                            let win = &wins[w as usize];
                            let edge = metal.map_or_else(Vec::new, |m| m.edge_points(kit, win));
                            Ok(mem[w as usize]
                                .iter()
                                .flat_map(|&n| {
                                    if let Some(e) = &eco
                                        && !redo[n as usize]
                                    {
                                        // A net that keeps its metal: its window in this clip.
                                        return local_plan(
                                            kit,
                                            input,
                                            &pins,
                                            &st[n as usize],
                                            n,
                                            win,
                                            &e.open[n as usize],
                                        )
                                        .into_iter()
                                        .collect();
                                    }
                                    row0_plans(
                                        kit,
                                        input,
                                        &pins,
                                        self.guides,
                                        &edge,
                                        &st[n as usize],
                                        n,
                                        win,
                                    )
                                })
                                .collect())
                        })?
                    } else {
                        let (st, want): (&[NetGeom], &[Vec<Wanted>]) = (&store, &wanted);
                        phases.map("rip", &mine, |i, &w| {
                            job.check()?;
                            let w = &wins[w as usize];
                            let mut v: Vec<RipPlan> = want[i]
                                .iter()
                                .flat_map(|&(n, _, empty)| {
                                    plans_of(kit, input, &pins, &st[n as usize], n, w.rect)
                                        .into_iter()
                                        .map(move |p| RipPlan {
                                            empty,
                                            defer: !empty || small,
                                            ..p
                                        })
                                })
                                .collect();
                            let hp = |p: &RipPlan| {
                                let xs = p.terms.iter().map(|t| t.1.x);
                                let ys = p.terms.iter().map(|t| t.1.y);
                                let span = |it: &mut dyn Iterator<Item = i32>| {
                                    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
                                    for x in it {
                                        lo = lo.min(x);
                                        hi = hi.max(x);
                                    }
                                    if lo > hi {
                                        0
                                    } else {
                                        i64::from(hi) - i64::from(lo)
                                    }
                                };
                                span(&mut xs.into_iter()) + span(&mut ys.into_iter())
                            };
                            // As in the first pass: what only passes through first, then small
                            // nets first.
                            v.sort_by_key(|p| {
                                (p.terms.iter().any(|t| t.2.is_some()), hp(p), p.net)
                            });
                            Ok(v)
                        })?
                    };
                    // The rip-up: one edit for the colour, the windows in order. A net that keeps
                    // its metal is not ripped until a route of it is written back.
                    phases.serial("edit", || {
                        rip_edit(
                            kit,
                            input,
                            engine,
                            &mut store,
                            (&mut wire_dbu, &mut n_vias),
                            (&mut changed, &mut dirty),
                            &mut plans,
                            &|_, _, p| !p.defer,
                        );
                    });
                    // The routes, in parallel.
                    let outs: Vec<Window> = {
                        let e: &Store = engine;
                        let pl = &plans;
                        // The costly windows (by the terminals of their plans) start first, so no
                        // large one is left for the end; the results go back to their slots.
                        let idx: Vec<usize> = (0..mine.len()).collect();
                        // A clip routes every net of its queue among the metal of all the others, so
                        // its work grows with the nets times their terminals; the search window is
                        // sized by its terminals.
                        let cost = |i: usize| {
                            let t = pl[i].iter().map(|p| p.terms.len()).sum::<usize>();
                            t * pl[i].len().max(1)
                        };
                        // One shared queue in the order of falling cost (`map_costed`), not a split
                        // of the sorted list: the leaf of a split that holds the costliest clips
                        // would run them one after the other on one thread.
                        let got = phases.map_costed(
                            "repair",
                            &idx,
                            |k| cost(idx[k]) as u64,
                            |_, &i| {
                                job.check()?;
                                let w = &wins[mine[i] as usize];
                                let wr = &rows[mine[i] as usize];
                                Ok(route_plans(
                                    kit,
                                    input,
                                    &pins,
                                    self.guides,
                                    prices_of(o, wr),
                                    e,
                                    w,
                                    &pl[i],
                                    wr,
                                    every,
                                    ta_metal.as_ref().map(|metal| initdr::Row0 {
                                        metal,
                                        map: &clip_map,
                                        me: mine[i] as usize,
                                    }),
                                    job,
                                ))
                            },
                        )?;
                        // A cancel inside a window ended its searches: what the windows hold
                        // is no result.
                        job.check()?;
                        let mut slots: Vec<Option<Window>> =
                            (0..mine.len()).map(|_| None).collect();
                        for (&i, r) in idx.iter().zip(got) {
                            slots[i] = Some(r);
                        }
                        slots.into_iter().flatten().collect()
                    };
                    let mut outs = outs;
                    if small {
                        // Per worker the clip with the fewest violations at its end is the one that
                        // is written back (when it is no worse than at its start); the others were
                        // tries.
                        let ran: Vec<usize> =
                            (0..mine.len()).filter(|&i| outs[i].5.init > 0).collect();
                        let results: Vec<(usize, usize)> = ran
                            .iter()
                            .map(|&i| (ids[mine[i] as usize], outs[i].5.after))
                            .collect();
                        let keep: Vec<usize> = flows::best_per_id(&results)
                            .into_iter()
                            .map(|(_, r)| ran[r])
                            .collect();
                        for (i, out) in outs.iter_mut().enumerate() {
                            if keep.contains(&i) {
                                changed_by_flow |= !out.2 && out.5.after != out.5.init;
                            } else {
                                out.0 = vec![None; out.0.len()];
                                out.2 = false;
                            }
                        }
                    }
                    // The members that kept their metal and were routed again lose the old one now.
                    phases.serial("edit", || {
                        rip_edit(
                            kit,
                            input,
                            engine,
                            &mut store,
                            (&mut wire_dbu, &mut n_vias),
                            (&mut changed, &mut dirty),
                            &mut plans,
                            &|wi, k, p| p.defer && outs[wi].0[k].is_some(),
                        );
                    });
                    // The new metal: one edit for the colour, the windows in order.
                    phases.serial("edit", || {
                        let per_window = EDIT_PER_WINDOW.load(Ordering::Relaxed);
                        let mut new_ids: Vec<u32> = Vec::new();
                        let mut add: Vec<Shape> = Vec::new();
                        let mut what: Vec<Landed> = Vec::new();
                        for (wi, (ps, (routed, _, kept, failed, most, clip))) in
                            plans.iter().zip(&outs).enumerate()
                        {
                            if let Some(c) = &clip.ctr {
                                busy_it += c.busy_ns;
                                pops_it += c.pops;
                                let mut c = (**c).clone();
                                if *kept {
                                    let r = wins[mine[wi] as usize].rect;
                                    let key = (r.lo.x, r.lo.y, r.hi.x, r.hi.y);
                                    if refused_seen.insert(key, clip.sig) == Some(clip.sig) {
                                        c.refused_same = 1;
                                        c.refused_same_busy_ns = c.busy_ns;
                                    }
                                }
                                report.search.merge(&c);
                                row_ctr.merge(&c);
                            }
                            if !ps.is_empty() {
                                stat.clips_run += 1;
                            }
                            if *kept {
                                stat.refused += 1;
                                stat.refused_work += clip.searched;
                            }
                            stat.failed_searches += failed;
                            stat.most_tries = stat.most_tries.max(*most);
                            for (p, r) in ps.iter().zip(routed) {
                                if p.terms.is_empty()
                                    && p.inside.is_empty()
                                    && p.inside_vias.is_empty()
                                {
                                    continue;
                                }
                                if p.defer && r.is_none() {
                                    // It kept its metal in the engine and nothing named it.
                                    continue;
                                }
                                stat.ripped += 1;
                                let (wires, vias, at) = if let Some((w, v, a)) = r {
                                    (w.clone(), v.clone(), a.clone())
                                } else {
                                    (p.inside.clone(), p.inside_vias.clone(), p.access.clone())
                                };
                                let id = input.nets[p.net as usize].id;
                                for w in &wires {
                                    add.push(wire_shape(kit, w, id));
                                }
                                for v in &vias {
                                    via_shapes(input, v, id, &mut add);
                                }
                                what.push((p.net, wires, vias, at));
                            }
                            if per_window {
                                let (ids, d) = engine.edit_rects(&[], &add);
                                new_ids.extend(ids);
                                dirty.extend(d);
                                add.clear();
                            }
                        }
                        // One edit for the colour, the new shapes numbered in window order.
                        let (ids, d) = engine.edit_rects(&[], &add);
                        new_ids.extend(ids);
                        dirty.extend(d);
                        let mut it = new_ids.into_iter();
                        for (net, wires, vias, at) in what {
                            // The pins that went to another point.
                            for (pin, t) in at {
                                let now =
                                    terminals_now(&cur_terms, input, net as usize)[pin as usize];
                                if now != t {
                                    if cur_terms[net as usize].is_empty() {
                                        cur_terms[net as usize]
                                            .clone_from(&input.nets[net as usize].terminals);
                                    }
                                    cur_terms[net as usize][pin as usize] = t;
                                    stat.moved += 1;
                                }
                            }
                            let g = &mut store[net as usize];
                            for w in wires {
                                if let Some(s) = it.next() {
                                    wire_dbu.touch(net);
                                    g.wires.push((w, s));
                                }
                            }
                            for v in vias {
                                let n = input.vias[v.via as usize].pieces.len();
                                let first = it.next();
                                for _ in 1..n {
                                    it.next();
                                }
                                if let Some(s) = first {
                                    n_vias.add(&v);
                                    g.vias.push((v, s));
                                }
                            }
                        }
                    });
                    // The removed shapes and polygons stay in the engine until it is built again: once
                    // they are as many as the live ones, build it from the live shapes and renumber.
                    if engine.wants_rebuild() {
                        let map = phases.serial("rebuild", || engine.rebuild())?;
                        for g in &mut store {
                            for w in &mut g.wires {
                                w.1 = map[w.1 as usize];
                            }
                            for v in &mut g.vias {
                                v.1 = map[v.1 as usize];
                            }
                        }
                    }
                    // The regions whose shapes changed, checked again.
                    recheck(
                        (phases, job),
                        engine,
                        (&tiles, &tile_index, halo + 2),
                        &mut dirty,
                        (&mut by_tile, &mut cur),
                    )?;
                }
                // The nets this iteration modified lose their loops, as the reference removes
                // them after each iteration; the rows after it repair what it leaves.
                let touched: Vec<u32> = {
                    let mut t = changed[mark..].to_vec();
                    t.sort_unstable();
                    t.dedup();
                    t
                };
                let cut = cut_loops(
                    &LoopEnv {
                        kit,
                        input,
                        phases,
                        job,
                        tiles: (&tiles, &tile_index, halo + 2),
                        last: k == last,
                    },
                    engine,
                    (&mut store, &cur_terms),
                    (&mut wire_dbu, &mut n_vias),
                    &touched,
                    (&mut by_tile, &mut cur),
                )?;
                stat.loops_cut = cut.0;
                stat.loops_kept = cut.1;
                changed.sort_unstable();
                changed.dedup();
                wire_dbu.flush(&store);
                let mut it = count(cur.per_rule, k, wire_dbu.total(), n_vias.total());
                it.mode = stat.mode;
                it.flow = stat.flow;
                if small {
                    flow_state.set_effective(changed_by_flow);
                }
                it.windows = stat.windows;
                it.colours = stat.colours;
                it.ripped = stat.ripped;
                it.refused_work = stat.refused_work;
                it.failed_searches = stat.failed_searches;
                it.clips_run = stat.clips_run;
                it.refused = stat.refused;
                it.most_tries = stat.most_tries;
                it.moved = stat.moved;
                it.loops_cut = stat.loops_cut;
                it.loops_kept = stat.loops_kept;
                let total = it.violations;
                // An ECO ranks a state by `eco_rank`: a state that ends the ECO beats every
                // other, then the fewest violations plus open changed nets.
                let rank = if eco.is_some() {
                    eco_open = open_changed(&store, &cur_terms);
                    eco_rank(eco_open.len() as u64, total, allowed)
                } else {
                    total
                };
                send_row(env, o.iterations, &it, &wire_dbu.by);
                report.iterations.push(it);
                report.pops.push(pops_it);
                report.busy_ns.push(busy_it);
                report.row_ctr.push(row_ctr);
                report.stop_iteration = k;
                if let Some(it) = report.iterations.last() {
                    on_iter(&IterDone {
                        iter: it,
                        row: k,
                        wire_by: &wire_dbu.by,
                        vias_by: &n_vias.by,
                        clip_size: size,
                        pops: pops_it,
                        busy_ns: busy_it,
                        wall_ns: u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
                        ctr: &report.row_ctr[k as usize],
                    });
                }
                if rank < best.0 {
                    best = (rank, k);
                    phases.serial("best", || {
                        take_best(
                            &mut changed,
                            &store,
                            &cur_terms,
                            &mut best_routes,
                            &mut best_terms,
                        );
                    });
                }
                if let Some(save) = carry.save.as_mut() {
                    let mut by_id: Vec<(u32, u32, Saved)> = Vec::new();
                    for (n, g) in store.iter().enumerate() {
                        by_id.extend(g.wires.iter().map(|(w, id)| {
                            let p = Saved::Wire((w.layer, (w.a.x, w.a.y), (w.b.x, w.b.y)));
                            (*id, n as u32, p)
                        }));
                        by_id.extend(
                            g.vias.iter().map(|(v, id)| {
                                (*id, n as u32, Saved::Via((v.via, (v.at.x, v.at.y))))
                            }),
                        );
                    }
                    by_id.sort_unstable_by_key(|x| x.0);
                    let terms = |l: &[Vec<Terminal>]| -> Vec<Vec<saved::T>> {
                        l.iter()
                            .map(|ts| ts.iter().map(saved::term_of).collect())
                            .collect()
                    };
                    let carried = Carried {
                        row: k,
                        nets: input.nets.len() as u32,
                        fixed: fixed_len,
                        history: report.iterations.iter().map(|i| i.violations).collect(),
                        tiles: tiles.iter().map(saved::rect_of).collect(),
                        metal: by_id.into_iter().map(|x| (x.1, x.2)).collect(),
                        terms: terms(&cur_terms),
                        best,
                        best_routes: best_routes
                            .iter()
                            .map(|r| {
                                (
                                    r.wires
                                        .iter()
                                        .map(|w| (w.layer, (w.a.x, w.a.y), (w.b.x, w.b.y)))
                                        .collect(),
                                    r.vias.iter().map(|v| (v.via, (v.at.x, v.at.y))).collect(),
                                )
                            })
                            .collect(),
                        best_terms: terms(&best_terms),
                        changed: changed.clone(),
                        refused: refused_seen.iter().map(|(k, v)| (*k, *v)).collect(),
                        flow: flow_state.parts(),
                        growth: growth.parts(),
                    };
                    save(&carried)?;
                }
                // An ECO ends when no changed net is open and the violations are no more than
                // the design had before the change; without an allowance, when none is left.
                if eco_open.is_empty() && total <= allowed {
                    report.stop = if total == 0 {
                        RepairStop::Clean
                    } else {
                        RepairStop::Settled
                    };
                    break;
                }
            }
            Ok(())
        })();
        if let Err(d) = rows_run {
            // A cancel after the first iteration ended keeps the best state, as the limit of the
            // iterations does; before it there is no state to keep.
            let cancel = d.code().as_str() == craft_kernel::codes::CANCELLED.as_str();
            if !cancel || best.0 == u64::MAX {
                return Err(d);
            }
            report.search = search_done;
            report.stop = RepairStop::Cancelled;
        }
        if report.stop == RepairStop::Iterations
            && eco.is_some()
            && cur.list.is_empty()
            && !eco_open.is_empty()
        {
            report.stop = RepairStop::Open;
        }
        report.best = best.1;
        report.tiles = tiles.len() as u64;
        report.rechecked_tiles = cur.rechecked;
        // The nets that fell back in a row after the state kept were not routed again in it.
        report.eco_fell_back = if best.1 >= 2 { fell_back } else { Vec::new() };
        // The state kept is not that of the last row: one more row of its figures at the
        // iteration of the last row, then the stop.
        // The command sends the stop after it has stored and counted the routes.
        report.row_end = track.last().map(|iter| RowEnd {
            iter,
            limit: o.iterations,
            last: track.values(),
            stop: report.stop.name(),
        });
        let (rss, hwm) = super::counters::resident_kib();
        report.rss.push(("repair_end", rss, hwm));
        Ok((best_routes, best_terms, report))
    }
}

/// The check of the regions of `dirty` and the violations they hold now: the regions whose
/// shapes changed (grown by `reach`) are checked again and the violation list takes their old
/// lists out and their new lists in.
fn recheck(
    (phases, job): (&Phased<'_>, &Job),
    engine: &Store,
    (tiles, tile_index, reach): (&[Rect], &TileIndex, i32),
    dirty: &mut Vec<Rect>,
    (by_tile, cur): (&mut [Vec<Violation>], &mut Violations),
) -> Result<(), Diagnostic> {
    let again: Vec<u32> = tile_index.touched(tiles, dirty, reach);
    dirty.clear();
    cur.rechecked += again.len() as u64;
    let fresh = phases.map("check", &again, |_, &t| {
        job.check()?;
        Ok(engine.check_window(tiles[t as usize])?.violations)
    })?;
    cur.replace(
        again.iter().flat_map(|&t| by_tile[t as usize].iter()),
        fresh.iter().flatten(),
    );
    for (t, v) in again.into_iter().zip(fresh) {
        by_tile[t as usize] = v;
    }
    Ok(())
}

/// What the removal of loops reads.
struct LoopEnv<'a> {
    kit: &'a Kit<'a>,
    input: &'a DetailedInput,
    phases: &'a Phased<'a>,
    job: &'a Job,
    tiles: (&'a [Rect], &'a TileIndex, i32),
    /// The last iteration: nothing may be left worse than it was.
    last: bool,
}

/// Takes the metal that only closes a loop out of the nets `nets` (sorted; the nets the
/// iteration modified), as the connectivity check of the reference does after each iteration
/// (`loops.rs`). The nets are looked at in parallel in chunks of 64 (each one's graph is its
/// own, so memory is threads times the largest net), the edits are one serial edit of the
/// engine in net order, and the regions they touch are checked again. In the last iteration a
/// removal that leaves more violations than there were is taken back whole, so the repair never
/// ends worse than it was. Returns the nets that lost metal and the nets whose loop stays.
fn cut_loops(
    e: &LoopEnv<'_>,
    engine: &mut Store,
    (store, terms): (&mut [NetGeom], &[Vec<Terminal>]),
    (wire_dbu, n_vias): (&mut WireBy, &mut ViaBy),
    nets: &[u32],
    (by_tile, cur): (&mut [Vec<Violation>], &mut Violations),
) -> Result<(u64, u64), Diagnostic> {
    use super::loops::{Look, look};
    let chunks: Vec<&[u32]> = nets.chunks(64).collect();
    let looks: Vec<Vec<(u32, Look)>> = {
        let held: &[NetGeom] = store;
        e.phases.map("loops", &chunks, |_, c| {
            e.job.check()?;
            Ok(c.iter()
                .map(|&n| {
                    let t = terminals_now(terms, e.input, n as usize);
                    (
                        n,
                        look(
                            e.kit,
                            e.input,
                            t,
                            &route_of(&held[n as usize]),
                            e.input.held.of(e.input.nets[n as usize].id),
                        ),
                    )
                })
                .collect())
        })?
    };
    let mut kept = 0u64;
    // Per net the route it had and the one it has now.
    let mut edits: Vec<(u32, RoutedNet, RoutedNet)> = Vec::new();
    for (n, l) in looks.into_iter().flatten() {
        match l {
            Look::Clean => {}
            Look::Skipped => kept += 1,
            Look::Cut(c) => {
                let old = route_of(&store[n as usize]);
                // The access vias the store does not hold stay in the fixed shapes.
                let vias = c
                    .route
                    .vias
                    .iter()
                    .filter(|v| old.vias.binary_search(v).is_ok())
                    .copied()
                    .collect();
                if c.cycles.1 > 0 {
                    kept += 1;
                }
                let new = RoutedNet {
                    wires: c.route.wires,
                    vias,
                };
                edits.push((n, old, new));
            }
        }
    }
    if edits.is_empty() {
        return Ok((0, kept));
    }
    let before: u64 = cur.per_rule.iter().sum();
    let mut dirty: Vec<Rect> = Vec::new();
    let now: Vec<(u32, &RoutedNet)> = edits.iter().map(|x| (x.0, &x.2)).collect();
    replace_metal(
        e.kit,
        e.input,
        engine,
        (store, (wire_dbu, n_vias)),
        &now,
        &mut dirty,
    );
    recheck(
        (e.phases, e.job),
        engine,
        e.tiles,
        &mut dirty,
        (by_tile, cur),
    )?;
    if e.last && cur.per_rule.iter().sum::<u64>() > before {
        let back: Vec<(u32, &RoutedNet)> = edits.iter().map(|x| (x.0, &x.1)).collect();
        replace_metal(
            e.kit,
            e.input,
            engine,
            (store, (wire_dbu, n_vias)),
            &back,
            &mut dirty,
        );
        recheck(
            (e.phases, e.job),
            engine,
            e.tiles,
            &mut dirty,
            (by_tile, cur),
        )?;
        return Ok((0, kept + edits.len() as u64));
    }
    Ok((edits.len() as u64, kept))
}

/// Gives each net of `nets` the metal of its route: the wires of the net are all replaced, the
/// vias that are not in the route go and those of the route that the net does not hold come.
fn replace_metal(
    kit: &Kit<'_>,
    input: &DetailedInput,
    engine: &mut Store,
    (store, (wire_dbu, n_vias)): (&mut [NetGeom], (&mut WireBy, &mut ViaBy)),
    nets: &[(u32, &RoutedNet)],
    dirty: &mut Vec<Rect>,
) {
    let mut remove: Vec<u32> = Vec::new();
    let mut add: Vec<Shape> = Vec::new();
    // Per net the wires and the vias that come.
    let mut coming: Vec<(u32, Vec<RoutedWire>, Vec<RoutedVia>)> = Vec::new();
    for &(n, route) in nets {
        let g = &mut store[n as usize];
        let id = input.nets[n as usize].id;
        remove.extend(g.wires.iter().map(|w| w.1));
        g.wires.clear();
        wire_dbu.touch(n);
        let going: Vec<u32> = g
            .vias
            .iter()
            .filter(|v| route.vias.binary_search(&v.0).is_err())
            .map(|v| v.1)
            .collect();
        take_ids(&mut g.vias, &going, |v| {
            n_vias.sub(&v.0);
            let k = input.vias[v.0.via as usize].pieces.len() as u32;
            remove.extend(v.1..v.1 + k);
        });
        let new_vias: Vec<RoutedVia> = route
            .vias
            .iter()
            .filter(|v| !g.vias.iter().any(|x| x.0 == **v))
            .copied()
            .collect();
        for w in &route.wires {
            add.push(wire_shape(kit, w, id));
        }
        for v in &new_vias {
            via_shapes(input, v, id, &mut add);
        }
        coming.push((n, route.wires.clone(), new_vias));
    }
    remove.sort_unstable();
    let (ids, d) = engine.edit_rects(&remove, &add);
    dirty.extend(d);
    let mut it = ids.into_iter();
    for (n, wires, vias) in coming {
        let g = &mut store[n as usize];
        for w in wires {
            if let Some(s) = it.next() {
                g.wires.push((w, s));
            }
        }
        for v in vias {
            let k = input.vias[v.via as usize].pieces.len();
            let first = it.next();
            for _ in 1..k {
                it.next();
            }
            if let Some(s) = first {
                n_vias.add(&v);
                g.vias.push((v, s));
            }
        }
    }
}

/// What the repair gives back: the routes, the terminals of the nets whose pins moved and the report.
type Repaired = (Vec<RoutedNet>, Vec<Vec<Terminal>>, RepairReport);

/// What a window gave a net: the net, its wires, its vias and the points of its pins with a set.
type Landed = (u32, Vec<RoutedWire>, Vec<RoutedVia>, Vec<(u32, Terminal)>);

/// The violations of all regions in the canonical order, each once, kept between iterations. A
/// violation on the edge of two regions may come from both lists, so each entry counts the lists
/// that hold it and goes when no list does. An iteration changes the lists of the regions it
/// checked again only: `replace` sorts the violations of those lists (old ones taken out, new
/// ones put in) and merges that delta into the list, which is one block copy of the entries
/// that stay and a search per changed violation. The count per rule is kept with it.
struct Violations {
    list: Vec<Violation>,
    /// The lists that hold each violation.
    held: Vec<u32>,
    /// The violations per rule, by the index of the rule in `Rule::ALL`.
    per_rule: [u64; Rule::ALL.len()],
    /// The tiles checked again after the first check.
    rechecked: u64,
}

impl Violations {
    /// The violations of the lists of `by_tile`.
    fn new(by_tile: &[Vec<Violation>]) -> Violations {
        let mut all: Vec<Violation> = by_tile.iter().flatten().copied().collect();
        craft_kernel::sort_by_key(&mut all, |x| *x);
        let mut out = Violations {
            list: Vec::new(),
            held: Vec::new(),
            per_rule: [0; Rule::ALL.len()],
            rechecked: 0,
        };
        for v in all {
            if out.list.last() == Some(&v) {
                *out.held.last_mut().unwrap_or(&mut 0) += 1;
            } else {
                out.per_rule[v.rule as usize] += 1;
                out.list.push(v);
                out.held.push(1);
            }
        }
        out
    }

    /// Takes the violations of the lists `old` out and those of the lists `new` in.
    fn replace<'a>(
        &mut self,
        old: impl Iterator<Item = &'a Violation>,
        new: impl Iterator<Item = &'a Violation>,
    ) {
        let mut delta: Vec<(Violation, i64)> = old.map(|v| (*v, -1)).collect();
        delta.extend(new.map(|v| (*v, 1)));
        craft_kernel::sort_by_key(&mut delta, |d| d.0);
        let cap = self.list.len() + delta.len();
        let (mut list, mut held) = (Vec::with_capacity(cap), Vec::with_capacity(cap));
        let mut at = 0;
        let mut d = 0;
        while d < delta.len() {
            let v = delta[d].0;
            let mut by = 0i64;
            while d < delta.len() && delta[d].0 == v {
                by += delta[d].1;
                d += 1;
            }
            let p = at + self.list[at..].partition_point(|x| *x < v);
            list.extend_from_slice(&self.list[at..p]);
            held.extend_from_slice(&self.held[at..p]);
            at = p;
            let present = self.list.get(at) == Some(&v);
            let now = by + if present { i64::from(self.held[at]) } else { 0 };
            if present {
                if now <= 0 {
                    self.per_rule[v.rule as usize] -= 1;
                } else {
                    list.push(v);
                    held.push(now as u32);
                }
                at += 1;
            } else if now > 0 {
                self.per_rule[v.rule as usize] += 1;
                list.push(v);
                held.push(now as u32);
            }
        }
        list.extend_from_slice(&self.list[at..]);
        held.extend_from_slice(&self.held[at..]);
        (self.list, self.held) = (list, held);
    }
}

/// Copies the routes and the terminals of the nets in `changed` (the nets whose metal changed
/// since the best state was last taken) to the best state, and empties `changed`. A net not in
/// `changed` keeps what the best state holds, so its terminals and its routes never come from
/// different rounds.
fn take_best(
    changed: &mut Vec<u32>,
    store: &[NetGeom],
    cur_terms: &[Vec<Terminal>],
    best_routes: &mut [RoutedNet],
    best_terms: &mut [Vec<Terminal>],
) {
    for &n in changed.iter() {
        best_routes[n as usize] = route_of(&store[n as usize]);
        best_terms[n as usize].clone_from(&cur_terms[n as usize]);
    }
    changed.clear();
}

/// The route of one net of the store, sorted.
fn route_of(g: &NetGeom) -> RoutedNet {
    let mut r = RoutedNet {
        wires: g.wires.iter().map(|x| x.0).collect(),
        vias: g.vias.iter().map(|x| x.0).collect(),
    };
    r.wires.sort_unstable();
    r.vias.sort_unstable();
    r
}

/// Cuts the wires of the nets `nets` (sorted) that a rectangle of `rects` meets only in part at the
/// edges of the rectangles, along the wire: the engine and the store hold the pieces instead (new
/// shapes, in the order of the wires, after all the others), the metal is the same. A piece that
/// only touches a rectangle stays outside it, as in `plan_of`.
fn cut_wires(
    kit: &Kit<'_>,
    input: &DetailedInput,
    engine: &mut Store,
    store: &mut [NetGeom],
    nets: &[u32],
    rects: &[Rect],
) {
    let mut remove: Vec<u32> = Vec::new();
    let mut add: Vec<Shape> = Vec::new();
    // Per net the shapes that go and the pieces that come.
    let mut done: Vec<(u32, Vec<u32>, Vec<RoutedWire>)> = Vec::new();
    for &n in nets {
        let g = &store[n as usize];
        let id = input.nets[n as usize].id;
        let (mut gone, mut pieces) = (Vec::new(), Vec::new());
        for &(w, sid) in &g.wires {
            let horizontal = w.a.y == w.b.y;
            let (a0, a1, across) = if horizontal {
                (w.a.x.min(w.b.x), w.a.x.max(w.b.x), w.a.y)
            } else {
                (w.a.y.min(w.b.y), w.a.y.max(w.b.y), w.a.x)
            };
            let mut cuts: Vec<i32> = Vec::new();
            for r in rects {
                let (r0, r1, c0, c1) = if horizontal {
                    (r.lo.x, r.hi.x, r.lo.y, r.hi.y)
                } else {
                    (r.lo.y, r.hi.y, r.lo.x, r.hi.x)
                };
                if across < c0 || across > c1 || a1 < r0 || a0 > r1 {
                    continue;
                }
                cuts.extend([r0, r1].into_iter().filter(|&c| c > a0 && c < a1));
            }
            if cuts.is_empty() {
                continue;
            }
            cuts.sort_unstable();
            cuts.dedup();
            let pt = |v: i32| {
                if horizontal {
                    Point { x: v, y: across }
                } else {
                    Point { x: across, y: v }
                }
            };
            gone.push(sid);
            let mut from = a0;
            for c in cuts.into_iter().chain(std::iter::once(a1)) {
                pieces.push(RoutedWire {
                    layer: w.layer,
                    a: pt(from),
                    b: pt(c),
                });
                from = c;
            }
        }
        if gone.is_empty() {
            continue;
        }
        remove.extend_from_slice(&gone);
        for w in &pieces {
            add.push(wire_shape(kit, w, id));
        }
        done.push((n, gone, pieces));
    }
    if done.is_empty() {
        return;
    }
    let (ids, _) = engine.edit_rects(&remove, &add);
    let mut it = ids.into_iter();
    for (n, gone, pieces) in done {
        let g = &mut store[n as usize];
        take_ids(&mut g.wires, &gone, |_| {});
        for w in pieces {
            if let Some(s) = it.next() {
                g.wires.push((w, s));
            }
        }
    }
}

/// Rips the plans `go(window, plan)` selects out of the engine and the store: their lost metal
/// goes, the parts of it outside the window come back as new shapes (numbered in window order, as
/// one edit per window would number them). `wire_dbu` and `n_vias` are the totals of the store,
/// `changed` the nets whose metal changed and `dirty` the rectangles to check again.
#[allow(clippy::too_many_arguments, reason = "the state of one rip-up")]
fn rip_edit(
    kit: &Kit<'_>,
    input: &DetailedInput,
    engine: &mut Store,
    store: &mut [NetGeom],
    (wire_dbu, n_vias): (&mut WireBy, &mut ViaBy),
    (changed, dirty): (&mut Vec<u32>, &mut Vec<Rect>),
    plans: &mut [Vec<RipPlan>],
    go: &dyn Fn(usize, usize, &RipPlan) -> bool,
) {
    let per_window = EDIT_PER_WINDOW.load(Ordering::Relaxed);
    let mut new_ids: Vec<u32> = Vec::new();
    let mut remove: Vec<u32> = Vec::new();
    let mut add: Vec<Shape> = Vec::new();
    for (wi, ps) in plans.iter_mut().enumerate() {
        for (k, p) in ps.iter_mut().enumerate() {
            if !go(wi, k, p) {
                continue;
            }
            changed.push(p.net);
            let g = &store[p.net as usize];
            p.remove_wires.sort_unstable();
            p.remove_vias.sort_unstable();
            // The metal of a net is in the order of its shape ids: one search per shape that
            // goes, no pass over the net.
            let live = holds(&g.wires, &p.remove_wires) && holds(&g.vias, &p.remove_vias);
            // The wires are cut at the clips of the colour (`cut_wires`), so no wire is in two
            // windows and no window of the colour changed the metal of another.
            debug_assert!(live, "a plan reads the metal of its net as it is");
            let id = input.nets[p.net as usize].id;
            let g = &mut store[p.net as usize];
            remove.extend_from_slice(&p.remove_wires);
            if !p.remove_wires.is_empty() {
                wire_dbu.touch(p.net);
            }
            take_ids(&mut g.wires, &p.remove_wires, |_| {});
            take_ids(&mut g.vias, &p.remove_vias, |v| {
                n_vias.sub(&v.0);
                let n = input.vias[v.0.via as usize].pieces.len() as u32;
                remove.extend(v.1..v.1 + n);
            });
            for w in &p.keep {
                add.push(wire_shape(kit, w, id));
            }
        }
        if per_window {
            let (ids, d) = engine.edit_rects(&remove, &add);
            new_ids.extend(ids);
            dirty.extend(d);
            remove.clear();
            add.clear();
        }
    }
    // One edit for the colour: the new shapes are numbered in window order, as the edits one
    // after the other number them.
    let (ids, d) = engine.edit_rects(&remove, &add);
    new_ids.extend(ids);
    dirty.extend(d);
    let mut it = new_ids.into_iter();
    for (wi, ps) in plans.iter().enumerate() {
        for (k, p) in ps.iter().enumerate() {
            if !go(wi, k, p) {
                continue;
            }
            let g = &mut store[p.net as usize];
            for w in &p.keep {
                if let Some(s) = it.next() {
                    g.wires.push((*w, s));
                    wire_dbu.touch(p.net);
                }
            }
        }
    }
}

/// Whether every id of `ids` (sorted) is the shape of an entry of `list` (in the order of the
/// ids): one search per id.
fn holds<T>(list: &[(T, u32)], ids: &[u32]) -> bool {
    debug_assert!(list.windows(2).all(|w| w[0].1 < w[1].1), "ids ascend");
    ids.iter()
        .all(|id| list.binary_search_by_key(id, |x| x.1).is_ok())
}

/// Takes the entries of `list` (in the order of the ids) whose id is in `ids` out, in order,
/// and calls `f` on each. The entries behind the first one that goes move once.
fn take_ids<T>(list: &mut Vec<(T, u32)>, ids: &[u32], mut f: impl FnMut(&(T, u32))) {
    debug_assert!(list.windows(2).all(|w| w[0].1 < w[1].1), "ids ascend");
    debug_assert!(ids.windows(2).all(|w| w[0] < w[1]), "ids to take ascend");
    // The ids ascend, so the places do.
    let at: Vec<usize> = ids
        .iter()
        .filter_map(|id| list.binary_search_by_key(id, |x| x.1).ok())
        .collect();
    let Some(&first) = at.first() else { return };
    let mut gone = at.iter().peekable();
    let mut w = first;
    for r in first..list.len() {
        if gone.peek() == Some(&&r) {
            gone.next();
            f(&list[r]);
        } else {
            list.swap(w, r);
            w += 1;
        }
    }
    list.truncate(w);
}

/// The box of the `GCell` grid, the die: metal may land anywhere in it, so the check tiles
/// cover it whatever the shapes at the start.
fn die_of(input: &DetailedInput) -> Rect {
    let end = |v: &[i32]| {
        (
            v.first().copied().unwrap_or(0),
            v.last().copied().unwrap_or(0),
        )
    };
    let ((x0, x1), (y0, y1)) = (end(&input.xs), end(&input.ys));
    Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    }
}

/// The parts of `region` that no rectangle of `tiles` covers, as disjoint rectangles in a fixed
/// order (left, right, below, above of each cut, tile by tile).
fn uncovered(region: Rect, tiles: &[Rect]) -> Vec<Rect> {
    let mut open = vec![region];
    for t in tiles {
        if open.is_empty() {
            break;
        }
        let mut next = Vec::with_capacity(open.len() + 3);
        for r in open {
            let (lo, hi) = (
                Point {
                    x: r.lo.x.max(t.lo.x),
                    y: r.lo.y.max(t.lo.y),
                },
                Point {
                    x: r.hi.x.min(t.hi.x),
                    y: r.hi.y.min(t.hi.y),
                },
            );
            if lo.x >= hi.x || lo.y >= hi.y {
                next.push(r);
                continue;
            }
            let piece = |a: Point, b: Point| Rect { lo: a, hi: b };
            for q in [
                piece(r.lo, Point { x: lo.x, y: r.hi.y }),
                piece(Point { x: hi.x, y: r.lo.y }, r.hi),
                piece(Point { x: lo.x, y: r.lo.y }, Point { x: hi.x, y: lo.y }),
                piece(Point { x: lo.x, y: hi.y }, Point { x: hi.x, y: r.hi.y }),
            ] {
                if q.lo.x < q.hi.x && q.lo.y < q.hi.y {
                    next.push(q);
                }
            }
        }
        open = next;
    }
    open
}

/// The check regions (tiles) in bins, so the regions that meet a rectangle come from the bins it
/// meets and not from a pass over every region.
struct TileIndex {
    x0: i64,
    y0: i64,
    bin_len: i64,
    bins_per_axis: usize,
    bins: Vec<Vec<u32>>,
}

impl TileIndex {
    fn new(tiles: &[Rect]) -> TileIndex {
        let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for t in tiles {
            x0 = x0.min(i64::from(t.lo.x));
            y0 = y0.min(i64::from(t.lo.y));
            x1 = x1.max(i64::from(t.hi.x));
            y1 = y1.max(i64::from(t.hi.y));
        }
        if tiles.is_empty() {
            return TileIndex {
                x0: 0,
                y0: 0,
                bin_len: 1,
                bins_per_axis: 1,
                bins: vec![Vec::new()],
            };
        }
        let bins_per_axis = (tiles.len() as f64).sqrt().ceil().max(1.0) as usize;
        let bin_len = ((x1 - x0).max(y1 - y0) / bins_per_axis as i64 + 1).max(1);
        let mut ix = TileIndex {
            x0,
            y0,
            bin_len,
            bins_per_axis,
            bins: vec![Vec::new(); bins_per_axis * bins_per_axis],
        };
        for (k, t) in tiles.iter().enumerate() {
            let (bx0, bx1, by0, by1) = ix.range(*t);
            for by in by0..=by1 {
                for bx in bx0..=bx1 {
                    ix.bins[by * bins_per_axis + bx].push(k as u32);
                }
            }
        }
        ix
    }

    /// The bins a closed rectangle meets, clamped to the grid.
    fn range(&self, r: Rect) -> (usize, usize, usize, usize) {
        let b = |c: i64, o: i64| {
            (c - o)
                .div_euclid(self.bin_len)
                .clamp(0, self.bins_per_axis as i64 - 1) as usize
        };
        (
            b(i64::from(r.lo.x), self.x0),
            b(i64::from(r.hi.x), self.x0),
            b(i64::from(r.lo.y), self.y0),
            b(i64::from(r.hi.y), self.y0),
        )
    }

    /// The tiles that meet a rectangle of `dirty` grown by `reach`, once each, in order.
    fn touched(&self, tiles: &[Rect], dirty: &[Rect], reach: i32) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for d in dirty {
            let g = grown(*d, reach);
            let (bx0, bx1, by0, by1) = self.range(g);
            for by in by0..=by1 {
                for bx in bx0..=bx1 {
                    out.extend(
                        self.bins[by * self.bins_per_axis + bx]
                            .iter()
                            .copied()
                            .filter(|&t| touches(tiles[t as usize], g)),
                    );
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_eco_keeps_the_state_of_few_violations_and_an_open_net_over_a_joined_one_of_thousands() {
        use super::eco_rank;
        // Row 2 joins every pin with 11924 violations; a later row has 2 and two open nets.
        assert!(eco_rank(2, 2, 0) < eco_rank(0, 11924, 0));
        // An open net counts as one violation: the same violations with an open net rank lower.
        assert!(eco_rank(0, 5, 0) < eco_rank(1, 5, 0));
    }

    #[test]
    fn an_eco_rank_of_equal_sums_goes_to_the_state_with_fewer_open_nets() {
        use super::eco_rank;
        assert!(eco_rank(0, 4, 0) < eco_rank(1, 3, 0));
        assert!(eco_rank(1, 3, 0) < eco_rank(2, 2, 0));
    }

    #[test]
    fn an_eco_state_that_ends_the_eco_beats_every_state_that_does_not() {
        use super::eco_rank;
        // Joined and within the violations the design had: better than an open net with none.
        assert!(eco_rank(0, 5, 5) < eco_rank(1, 0, 5));
        // Joined above the allowance is not an end: the sum decides.
        assert!(eco_rank(1, 0, 5) < eco_rank(0, 6, 5));
    }

    #[test]
    fn wires_over_one_another_count_their_union_once_per_layer() {
        use super::{RoutedWire, union_by_layer};
        use craft_core::geom::Point;
        let w = |layer, a: (i32, i32), b: (i32, i32)| {
            (
                RoutedWire {
                    layer,
                    a: Point { x: a.0, y: a.1 },
                    b: Point { x: b.0, y: b.1 },
                },
                0u32,
            )
        };
        let wires = [
            w(0, (0, 5), (100, 5)),
            w(0, (40, 5), (60, 5)),
            w(0, (90, 5), (150, 5)),
            w(0, (200, 5), (210, 5)),
            w(1, (7, 0), (7, 30)),
            w(1, (7, 30), (7, 10)),
        ];
        assert_eq!(union_by_layer(&wires, 2), vec![150 + 10, 30]);
    }

    use super::{Prices, uncovered};
    use craft_core::geom::{Point, Rect};
    use sc_drc::{Owner, Rule, Tech, Violation};

    use super::super::graph::{Kit, LayerInfo, PairVia};
    use super::super::{
        DetailedInput, DetailedNet, DetailedOptions, RoutedNet, RoutedVia, RoutedWire, Terminal,
    };

    use super::super::window::Term;
    use super::super::window::{PieceRoute, grown, mark_route, touches};
    use super::{
        Marker, MarkerIndex, NetGeom, Pins, RipPlan, TileIndex, Violations, cell_of, groups_of,
        holds, offered, plan_of, take_ids,
    };
    use crate::access::{AccessVia, Piece};

    fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    pub(super) fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: at(x0, y0),
            hi: at(x1, y1),
        }
    }

    fn layer(lib: u16, horizontal: bool) -> LayerInfo {
        LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            layer_pitch: 200,
            wrong_way: false,
        }
    }

    fn input() -> DetailedInput {
        let p = |layer, r| Piece { layer, rect: r };
        let t = |x, y| Terminal {
            at: at(x, y),
            layer: 0,
            via: None,
        };
        DetailedInput {
            held: crate::detailed::held::Held::default(),
            pin_layers: Vec::new(),
            vias: vec![AccessVia {
                name: "v12".to_owned(),
                default: true,
                generated: false,
                bottom: 0,
                cut: 1,
                top: 2,
                pieces: vec![
                    p(0, rect(-50, -50, 50, 50)),
                    p(1, rect(-30, -30, 30, 30)),
                    p(2, rect(-50, -50, 50, 50)),
                ],
            }],
            nets: vec![DetailedNet {
                id: 9,
                terminals: vec![t(3100, 500), t(9100, 500)],
                ..DetailedNet::default()
            }],
            ..DetailedInput::default()
        }
    }

    pub(super) fn with_kit<R>(f: impl FnOnce(&Kit<'_>) -> R) -> R {
        let tech = Tech::new(&[], &[], 1000, 1).0;
        let xs: Vec<i32> = (0..=10).map(|k| k * 2000).collect();
        let pair = PairVia {
            via: 0,
            cut_lib: 1,
            bottom: rect(-50, -50, 50, 50),
            cut: rect(-30, -30, 30, 30),
            top: rect(-50, -50, 50, 50),
        };
        let kit = Kit {
            layers: vec![layer(0, true), layer(2, false)],
            pairs: vec![pair],
            xs: &xs,
            ys: &xs,
            pitch: 200,
            tech: &tech,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        f(&kit)
    }

    fn wire(layer: u8, a: Point, b: Point) -> RoutedWire {
        RoutedWire { layer, a, b }
    }

    /// A pin of layer 0 that only a via may reach, and the wires (100 wide) and vias (pads of
    /// 100, cut of 60) that may be near it.
    #[test]
    fn nothing_but_a_via_with_its_cut_inside_may_touch_a_pin_reached_by_a_via_only() {
        use super::super::ViaOnlyPin;
        use super::super::via_only::{edge_point, near, patch_ok, via_ok, wire_ok};

        let pins = [ViaOnlyPin {
            layer: 0,
            shapes: vec![(0, rect(1000, 450, 2000, 550))],
            pads: Vec::new(),
        }];
        let i = input();
        with_kit(|k| {
            // A wire that touches the end of the pin, one a unit short of it, one above.
            assert!(!wire_ok(k, &pins, 0, at(2050, 500), at(2500, 500)));
            assert!(wire_ok(k, &pins, 0, at(2051, 500), at(2500, 500)));
            assert!(wire_ok(k, &pins, 1, at(1500, 100), at(1500, 900)));
            assert!(wire_ok(k, &[], 0, at(2050, 500), at(2500, 500)));
            // A via with its cut inside, one beside the pin whose pad meets it, one apart.
            assert!(via_ok(k, &i, &pins, 0, at(1500, 500)));
            assert!(!via_ok(k, &i, &pins, 0, at(2040, 500)));
            assert!(via_ok(k, &i, &pins, 0, at(2101, 500)));
            // A patch from the via in the pin, and the same patch without that via.
            let via = RoutedVia {
                via: 0,
                at: at(1900, 500),
            };
            let patch = wire(0, at(1900, 500), at(2300, 500));
            assert!(patch_ok(k, &i, &pins, &patch, &[via]));
            let apart = RoutedVia {
                via: 0,
                at: at(5000, 500),
            };
            assert!(!patch_ok(k, &i, &pins, &patch, &[apart]));
            // The pad of an access via that sticks out of the pin is kept off like the pin.
            let padded = [ViaOnlyPin {
                pads: vec![rect(1950, 450, 2100, 550)],
                ..pins[0].clone()
            }];
            assert!(wire_ok(k, &pins, 0, at(2120, 500), at(2500, 500)));
            assert!(!wire_ok(k, &padded, 0, at(2120, 500), at(2500, 500)));
            // A search reads the pins near its box, by their shapes or their pads.
            assert_eq!(near(&pins, rect(1900, 0, 3000, 1000)).len(), 1);
            assert_eq!(near(&pins, rect(2050, 0, 3000, 1000)), []);
            assert_eq!(near(&padded, rect(2050, 0, 3000, 1000)).len(), 1);
            // A point of a clip edge from which the search could pass the pin stays.
            let far = at(2500, 500);
            assert_eq!(edge_point(k, &i, &pins, 0, far), (0, far));
            // On the pin, or so close that the next crossing track lies past it: the kit has
            // no layer two up, so the point takes the nearest free track of its own layer.
            for x in [1500, 2060] {
                let moved = edge_point(k, &i, &pins, 0, at(x, 500));
                assert_eq!(moved, (0, at(x, 300)), "{x}");
            }
            // A pin over every track of the `GCell` row leaves no point; it stays.
            let wall = [ViaOnlyPin {
                layer: 0,
                shapes: vec![(0, rect(1000, 0, 2000, 2000))],
                pads: Vec::new(),
            }];
            assert_eq!(
                edge_point(k, &i, &wall, 0, at(1500, 500)),
                (0, at(1500, 500))
            );
        });
    }

    /// Net 9 with two pins at 3100 and 9100 on row 500, each with an access via and two other
    /// points, one beside it and one far off; its wire joins them and the vias are ids 50 and 53.
    fn with_sets() -> (DetailedInput, NetGeom) {
        let mut i = input();
        let pad = |x, y| Terminal {
            at: at(x, y),
            layer: 0,
            via: Some(0),
        };
        i.nets[0].terminals = vec![pad(3100, 500), pad(9100, 500)];
        i.nets[0].alts = vec![vec![pad(3100, 700), pad(7100, 700)], vec![pad(9100, 700)]];
        let g = NetGeom {
            wires: vec![(wire(0, at(3100, 500), at(9100, 500)), 40)],
            vias: vec![
                (
                    RoutedVia {
                        via: 0,
                        at: at(3100, 500),
                    },
                    50,
                ),
                (
                    RoutedVia {
                        via: 0,
                        at: at(9100, 500),
                    },
                    53,
                ),
            ],
        };
        (i, g)
    }

    #[test]
    fn only_a_pin_inside_the_window_loses_its_via_and_is_offered_its_points_inside_it() {
        let (i, g) = with_sets();
        let pins = Pins {
            base: &i,
            sets: &i,
            cur: &[],
            on: true,
        };
        let r = rect(2000, 0, 6000, 2000);
        let p = with_kit(|k| plan_of(k, &i, &pins, &g, 0, r)).unwrap();
        // The via of the pin inside goes with the net, the one of the pin outside stays.
        assert_eq!(p.remove_vias, [50]);
        assert_eq!(p.access, [(0, i.nets[0].terminals[0])]);
        // Of the two other points of that pin, the one inside the window is offered.
        let sets = offered(&pins, r, &p);
        assert_eq!(sets[0], [i.nets[0].alts[0][0]], "{sets:?}");
        // The end of the kept wire is no pin: nothing is offered there.
        assert_eq!(sets.len(), p.terms.len());
        assert!(sets[1..].iter().all(Vec::is_empty), "{sets:?}");
        // With the repair not choosing points no pin is offered and no via is the net's.
        let off = Pins { on: false, ..pins };
        let q = with_kit(|k| plan_of(k, &i, &off, &g, 0, r)).unwrap();
        assert_eq!(q.access, []);
        assert!(offered(&off, r, &q).iter().all(Vec::is_empty));
    }

    #[test]
    fn a_search_after_a_move_reports_a_move_only_to_a_point_other_than_where_the_pin_is() {
        let t = |x| Terminal {
            at: at(x, 500),
            layer: 0,
            via: Some(0),
        };
        let term = Term {
            pin: Some(3),
            nodes: vec![10, 11, 12],
            idx: vec![0, 1, 2],
            price: vec![0, 7, 7],
            pts: vec![t(100), t(300), t(500)],
        };
        let mut v = vec![term];
        // The pin moved to the point of index 2: that one is the point it is at now.
        super::at_current(&mut v, &[(3, t(500))]);
        assert_eq!(v[0].idx, [2, 1, 0]);
        assert_eq!(v[0].price, [7, 7, 0]);
        // Another pin's entry changes nothing, and the point it is at already does nothing.
        super::at_current(&mut v, &[(4, t(100))]);
        super::at_current(&mut v, &[(3, t(500))]);
        assert_eq!(v[0].idx, [2, 1, 0]);
    }

    #[test]
    fn a_pin_with_kept_metal_at_it_is_not_offered_its_other_points() {
        // The wire reaches 1000 beyond the pin at 3100 and the window starts at the pin: the
        // kept stub ends at the pin point, and a pin that moved would leave it at an empty point.
        let (i, mut g) = with_sets();
        g.wires = vec![(wire(0, at(1000, 500), at(9100, 500)), 40)];
        let pins = Pins {
            base: &i,
            sets: &i,
            cur: &[],
            on: true,
        };
        let r = rect(3100, 0, 6000, 2000);
        let p = with_kit(|k| plan_of(k, &i, &pins, &g, 0, r)).unwrap();
        assert_eq!(p.terms[0].2, Some(0), "{:?}", p.terms);
        assert!(p.kept[0], "{:?}", p.kept);
        assert_eq!(offered(&pins, r, &p)[0], []);
        // A kept wire that only touches the window at the pin (zero length inside) is the same.
        let mut h = g.clone();
        h.wires = vec![
            (wire(0, at(1000, 500), at(3100, 500)), 40),
            (wire(0, at(3100, 500), at(5000, 500)), 41),
        ];
        let q = with_kit(|k| plan_of(k, &i, &pins, &h, 0, rect(3100, 0, 3100, 2000)));
        if let Some(q) = q {
            for (k, o) in offered(&pins, rect(3100, 0, 3100, 2000), &q)
                .iter()
                .enumerate()
            {
                assert!(!q.kept[k] || o.is_empty(), "{:?}", q.kept);
            }
        }
    }

    #[test]
    fn two_pins_in_one_part_are_not_offered_their_other_points() {
        // Both pins at one point: their parts are one, the route reaches them together.
        let (mut i, g) = with_sets();
        i.nets[0].terminals[1] = i.nets[0].terminals[0];
        i.nets[0].alts[1] = vec![Terminal {
            at: at(3100, 900),
            layer: 0,
            via: Some(0),
        }];
        let g = NetGeom {
            wires: vec![(wire(0, at(3100, 500), at(5000, 500)), 40)],
            vias: g.vias,
        };
        let pins = Pins {
            base: &i,
            sets: &i,
            cur: &[],
            on: true,
        };
        let r = rect(2000, 0, 6000, 2000);
        let p = with_kit(|k| plan_of(k, &i, &pins, &g, 0, r)).unwrap();
        let sets = offered(&pins, r, &p);
        assert_eq!(p.groups[0], p.groups[1], "{:?}", p.groups);
        assert_eq!(sets[0], []);
        assert_eq!(sets[1], []);
    }

    #[test]
    fn the_offer_is_half_open_at_the_window_edge() {
        let (mut i, g) = with_sets();
        let pad = |x, y| Terminal {
            at: at(x, y),
            layer: 0,
            via: Some(0),
        };
        i.nets[0].alts[0] = vec![
            pad(3100, 700),
            pad(5999, 700),
            pad(6000, 700),
            pad(3100, 2000),
        ];
        let pins = Pins {
            base: &i,
            sets: &i,
            cur: &[],
            on: true,
        };
        let r = rect(3100, 0, 6000, 2000);
        let p = with_kit(|k| plan_of(k, &i, &pins, &g, 0, r)).unwrap();
        let got = offered(&pins, r, &p)[0].clone();
        assert_eq!(got, [pad(3100, 700), pad(5999, 700)]);
    }

    #[test]
    fn the_best_state_takes_the_terminals_of_the_changed_nets_only() {
        let (i, _) = with_sets();
        let a = i.nets[0].terminals.clone();
        let mut b = a.clone();
        b[0] = i.nets[0].alts[0][0];
        // Net 0 moved a pin and changed; net 1 moved a pin in a round after, not yet taken.
        let cur = vec![b.clone(), b.clone()];
        let store = vec![
            NetGeom {
                wires: vec![(wire(0, at(100, 500), at(900, 500)), 3)],
                vias: Vec::new(),
            },
            NetGeom::default(),
        ];
        let mut best_routes = vec![RoutedNet::default(), RoutedNet::default()];
        let mut best_terms: Vec<Vec<Terminal>> = vec![Vec::new(), Vec::new()];
        let mut changed = vec![0u32];
        super::take_best(
            &mut changed,
            &store,
            &cur,
            &mut best_routes,
            &mut best_terms,
        );
        assert_eq!(changed, Vec::<u32>::new());
        assert_eq!(best_terms[0], b);
        assert_eq!(best_terms[1], Vec::<Terminal>::new());
        assert_eq!(best_routes[0].wires, [wire(0, at(100, 500), at(900, 500))]);
        // The terminals of the best state and its route are those of one round: a net not in
        // the list keeps both.
        assert_eq!(best_routes[1], RoutedNet::default());
    }

    #[test]
    fn the_point_a_pin_was_moved_to_is_the_one_it_is_at_and_its_old_one_is_offered() {
        let (i, _) = with_sets();
        let mut moved = i.nets[0].terminals.clone();
        moved[0] = i.nets[0].alts[0][0];
        let cur = vec![moved];
        let pins = Pins {
            base: &i,
            sets: &i,
            cur: &cur,
            on: true,
        };
        assert_eq!(pins.terminals(0)[0], i.nets[0].alts[0][0]);
        assert_eq!(pins.terminals(0)[1], i.nets[0].terminals[1]);
        assert_eq!(
            pins.others(0, 0),
            [i.nets[0].terminals[0], i.nets[0].alts[0][1]]
        );
    }

    #[test]
    fn a_wire_through_a_window_keeps_its_ends_and_meets_them_at_the_edges() {
        let i = input();
        let g = NetGeom {
            wires: vec![(wire(0, at(100, 500), at(9900, 500)), 40)],
            vias: Vec::new(),
        };
        let p = with_kit(|k| plan_of(k, &i, &Pins::plain(&i), &g, 0, rect(4000, 0, 6000, 2000)))
            .unwrap();
        assert_eq!(p.remove_wires, [40]);
        assert_eq!(
            p.keep,
            [
                wire(0, at(100, 500), at(4000, 500)),
                wire(0, at(6000, 500), at(9900, 500))
            ]
        );
        assert_eq!(p.inside, [wire(0, at(4000, 500), at(6000, 500))]);
        assert_eq!(
            p.terms,
            [(0, at(4000, 500), None), (0, at(6000, 500), None)]
        );
    }

    #[test]
    fn a_pin_on_lost_metal_is_a_terminal_and_one_away_from_it_is_not() {
        let i = input();
        // The wire ends on the pin at x = 3100; the pin at 9100 lies outside.
        let g = NetGeom {
            wires: vec![(wire(0, at(3100, 500), at(5000, 500)), 7)],
            vias: vec![(
                RoutedVia {
                    via: 0,
                    at: at(5000, 500),
                },
                8,
            )],
        };
        let p = with_kit(|k| plan_of(k, &i, &Pins::plain(&i), &g, 0, rect(2000, 0, 6000, 2000)))
            .unwrap();
        assert_eq!(p.remove_wires, [7]);
        assert_eq!(p.remove_vias, [8]);
        assert_eq!(p.keep, []);
        assert_eq!(p.terms, [(0, at(3100, 500), Some(0))]);
    }

    #[test]
    fn metal_that_only_touches_the_window_stays_and_joins_only_what_is_lost() {
        let i = input();
        // A vertical wire of layer 1 ends on the window's lower edge at a via that is lost; a
        // second one touches the edge where nothing is lost.
        let g = NetGeom {
            wires: vec![
                (wire(1, at(4100, 0), at(4100, 2000)), 1),
                (wire(1, at(5100, 0), at(5100, 2000)), 2),
                (wire(0, at(4100, 2000), at(4500, 2000)), 3),
            ],
            vias: vec![(
                RoutedVia {
                    via: 0,
                    at: at(4100, 2000),
                },
                4,
            )],
        };
        let p = with_kit(|k| plan_of(k, &i, &Pins::plain(&i), &g, 0, rect(4000, 2000, 6000, 4000)))
            .unwrap();
        assert_eq!(p.remove_wires, [3]);
        assert_eq!(p.remove_vias, [4]);
        assert_eq!(p.keep, []);
        assert_eq!(p.terms, [(1, at(4100, 2000), None)]);
        // Metal that misses the window gives no plan.
        let far =
            with_kit(|k| plan_of(k, &i, &Pins::plain(&i), &g, 0, rect(8000, 8000, 9000, 9000)));
        assert!(far.is_none());
    }

    #[test]
    fn terminals_joined_by_kept_metal_share_a_part() {
        let i = input();
        // A wire crosses the window twice with a loop outside on the right: the two points on
        // the right edge are joined by the kept wire on layer 1 and its two vias; the point on
        // the left edge is not.
        let g = NetGeom {
            wires: vec![
                (wire(0, at(100, 500), at(9100, 500)), 1),
                (wire(0, at(5000, 1500), at(9100, 1500)), 2),
                (wire(1, at(9100, 500), at(9100, 1500)), 3),
            ],
            vias: vec![
                (
                    RoutedVia {
                        via: 0,
                        at: at(9100, 500),
                    },
                    4,
                ),
                (
                    RoutedVia {
                        via: 0,
                        at: at(9100, 1500),
                    },
                    5,
                ),
            ],
        };
        let p = with_kit(|k| plan_of(k, &i, &Pins::plain(&i), &g, 0, rect(4000, 0, 6000, 2000)))
            .unwrap();
        assert_eq!(
            p.terms,
            [
                (0, at(4000, 500), None),
                (0, at(6000, 500), None),
                (0, at(6000, 1500), None)
            ]
        );
        assert_ne!(p.groups[0], p.groups[1]);
        assert_eq!(p.groups[1], p.groups[2]);
    }

    /// A deterministic stream of numbers below `n`.
    fn lcg(state: &mut u64, n: u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*state >> 33) % n
    }

    #[test]
    fn the_parts_of_a_net_equal_those_of_every_pair_compared() {
        let i = input();
        let mut st = 7u64;
        for round in 0..40 {
            // Wires of both directions on both layers, short and long, on a small lattice so many
            // of them touch.
            let n = 5 + lcg(&mut st, 60) as usize;
            let mut g = NetGeom::default();
            for k in 0..n {
                let layer = lcg(&mut st, 2) as u8;
                let (a, b, c) = (
                    lcg(&mut st, 12) as i32 * 100,
                    lcg(&mut st, 12) as i32 * 100,
                    lcg(&mut st, 12) as i32 * 100,
                );
                let (p, q) = if layer == 0 {
                    (at(a.min(b), c), at(a.max(b), c))
                } else {
                    (at(c, a.min(b)), at(c, a.max(b)))
                };
                g.wires.push((wire(layer, p, q), k as u32));
            }
            let terms: Vec<(u8, Point, Option<u32>)> = (0..=(round % 5))
                .map(|_| {
                    let l = lcg(&mut st, 2) as u8;
                    (
                        l,
                        at(lcg(&mut st, 12) as i32 * 100, lcg(&mut st, 12) as i32 * 100),
                        None,
                    )
                })
                .collect();
            let got = with_kit(|k| groups_of(k, &i, &g, &RipPlan::default(), &terms));
            // Reference: every pair of the same items.
            let mut items: Vec<(u8, Rect)> = g
                .wires
                .iter()
                .map(|(w, _)| (w.layer, rect(w.a.x, w.a.y, w.b.x, w.b.y)))
                .collect();
            let t0 = items.len();
            items.extend(
                terms
                    .iter()
                    .map(|t| (t.0, rect(t.1.x, t.1.y, t.1.x, t.1.y))),
            );
            let mut part: Vec<usize> = (0..items.len()).collect();
            loop {
                let mut moved = false;
                for a in 0..items.len() {
                    for b in 0..items.len() {
                        if items[a].0 == items[b].0
                            && touches(items[a].1, items[b].1)
                            && part[a] != part[b]
                        {
                            let m = part[a].min(part[b]);
                            part[a] = m;
                            part[b] = m;
                            moved = true;
                        }
                    }
                }
                if !moved {
                    break;
                }
            }
            let want: Vec<u32> = (t0..items.len()).map(|k| part[k] as u32).collect();
            assert_eq!(got, want, "round {round}");
        }
    }

    #[test]
    fn the_index_of_a_rule_is_its_place_in_all() {
        for (k, r) in Rule::ALL.iter().enumerate() {
            assert_eq!(*r as usize, k, "{r:?}");
        }
    }

    fn pool_violation(k: u64) -> Violation {
        Violation {
            layer: (k % 3) as u16,
            rect: rect(k as i32 * 10, 0, k as i32 * 10 + 5, 5),
            rule: Rule::ALL[(k as usize * 7) % Rule::ALL.len()],
            owners: [None, None],
            measure: None,
        }
    }

    #[test]
    fn the_violation_list_after_a_change_equals_the_list_made_again() {
        let mut st = 9u64;
        // Regions that share violations (one on the edge of two), lists that change in rounds.
        let mut by_tile: Vec<Vec<Violation>> = (0..8)
            .map(|_| {
                (0..lcg(&mut st, 12))
                    .map(|_| pool_violation(lcg(&mut st, 20)))
                    .collect()
            })
            .collect();
        let mut cur = Violations::new(&by_tile);
        for k in 1..=30u32 {
            let again: Vec<usize> = (0..by_tile.len())
                .filter(|_| lcg(&mut st, 3) == 0)
                .collect();
            let fresh: Vec<Vec<Violation>> = again
                .iter()
                .map(|_| {
                    (0..lcg(&mut st, 12))
                        .map(|_| pool_violation(lcg(&mut st, 20)))
                        .collect()
                })
                .collect();
            cur.replace(
                again.iter().flat_map(|&t| by_tile[t].iter()),
                fresh.iter().flatten(),
            );
            for (t, v) in again.into_iter().zip(fresh) {
                by_tile[t] = v;
            }
            // Equal to the list made again from every region.
            let whole = Violations::new(&by_tile);
            assert_eq!(cur.list, whole.list, "iteration {k}");
            assert_eq!(cur.held, whole.held, "iteration {k}");
            assert_eq!(cur.per_rule, whole.per_rule, "iteration {k}");
        }
    }

    #[test]
    fn the_sparse_marker_index_finds_the_markers_of_the_gcells_of_a_window() {
        with_kit(|kit| {
            let nx = kit.xs.len() - 1;
            let mut st = 21u64;
            let markers: Vec<Marker> = (0..60)
                .map(|_| {
                    let (x, y) = (lcg(&mut st, 20_000) as i32, lcg(&mut st, 20_000) as i32);
                    let (w, h) = (lcg(&mut st, 5000) as i32, lcg(&mut st, 5000) as i32);
                    (0, rect(x, y, (x + w).min(20_000), (y + h).min(20_000)))
                })
                .collect();
            let cells = |r: Rect| {
                (
                    usize::from(cell_of(kit.xs, r.lo.x)),
                    usize::from(cell_of(kit.xs, r.hi.x)).min(nx - 1),
                    usize::from(cell_of(kit.ys, r.lo.y)),
                    usize::from(cell_of(kit.ys, r.hi.y)).min(nx - 1),
                )
            };
            let ix = MarkerIndex::new(kit, &markers);
            for _ in 0..100 {
                let (a, b) = (lcg(&mut st, 10) as u16, lcg(&mut st, 10) as u16);
                let (c, d) = (lcg(&mut st, 10) as u16, lcg(&mut st, 10) as u16);
                let (lo, hi) = ((a.min(b), c.min(d)), (a.max(b), c.max(d)));
                let want: Vec<u32> = (0..markers.len() as u32)
                    .filter(|&k| {
                        let (x0, x1, y0, y1) = cells(markers[k as usize].1);
                        x0 <= usize::from(hi.0)
                            && x1 >= usize::from(lo.0)
                            && y0 <= usize::from(hi.1)
                            && y1 >= usize::from(lo.1)
                    })
                    .collect();
                assert_eq!(ix.of(nx, lo, hi), want, "{lo:?} {hi:?}");
            }
            assert_eq!(
                MarkerIndex::new(kit, &[]).of(nx, (0, 0), (9, 9)),
                Vec::<u32>::new()
            );
        });
    }

    #[test]
    fn the_uncovered_part_of_a_region_is_what_no_tile_covers() {
        let r = |a, b, c, d| Rect {
            lo: Point { x: a, y: b },
            hi: Point { x: c, y: d },
        };
        let region = r(0, 0, 100, 100);
        let tiles = [r(10, 10, 60, 90), r(50, 0, 120, 30), r(-5, -5, 5, 5)];
        let open = uncovered(region, &tiles);
        let area = |x: &Rect| i64::from(x.hi.x - x.lo.x) * i64::from(x.hi.y - x.lo.y);
        // Disjoint, inside the region, and the rest of the covered area.
        let mut cells = 0i64;
        for x in 0..100 {
            for y in 0..100 {
                let inside = |t: &Rect| t.lo.x <= x && x < t.hi.x && t.lo.y <= y && y < t.hi.y;
                let hits = open.iter().filter(|q| inside(q)).count();
                assert_eq!(hits, usize::from(!tiles.iter().any(inside)), "({x},{y})");
                cells += hits as i64;
            }
        }
        assert_eq!(cells, open.iter().map(area).sum::<i64>());
        assert_eq!(uncovered(region, &[r(-1, -1, 101, 101)]).len(), 0);
    }

    #[test]
    fn the_tiles_of_the_index_are_those_of_a_pass_over_every_tile() {
        let mut st = 11u64;
        let tiles: Vec<Rect> = (0..90)
            .map(|k| {
                let (x, y) = ((k % 10) * 1000 - 3000, (k / 10) * 700);
                rect(x, y, x + 1000, y + 700)
            })
            .collect();
        let ix = TileIndex::new(&tiles);
        for _ in 0..200 {
            let dirty: Vec<Rect> = (0..=lcg(&mut st, 4))
                .map(|_| {
                    let (x, y) = (
                        lcg(&mut st, 14000) as i32 - 4000,
                        lcg(&mut st, 8000) as i32 - 1000,
                    );
                    rect(
                        x,
                        y,
                        x + lcg(&mut st, 2500) as i32,
                        y + lcg(&mut st, 1500) as i32,
                    )
                })
                .collect();
            let want: Vec<u32> = (0..tiles.len() as u32)
                .filter(|&t| {
                    dirty
                        .iter()
                        .any(|d| touches(tiles[t as usize], grown(*d, 50)))
                })
                .collect();
            assert_eq!(ix.touched(&tiles, &dirty, 50), want);
        }
    }

    #[test]
    fn taking_shapes_out_of_a_net_equals_a_retain() {
        let mut st = 5u64;
        for _ in 0..50 {
            let n = lcg(&mut st, 30) as u32;
            let list: Vec<(u32, u32)> = (0..n).map(|k| (k * 7, k * 3 + 2)).collect();
            let ids: Vec<u32> = list
                .iter()
                .filter(|_| lcg(&mut st, 3) == 0)
                .map(|x| x.1)
                .collect();
            assert!(holds(&list, &ids));
            let mut a = list.clone();
            let mut gone = Vec::new();
            take_ids(&mut a, &ids, |x| gone.push(x.0));
            let mut b = list.clone();
            let mut gone_b = Vec::new();
            b.retain(|x| {
                let g = ids.binary_search(&x.1).is_ok();
                if g {
                    gone_b.push(x.0);
                }
                !g
            });
            assert_eq!((a, gone), (b, gone_b));
        }
        assert!(!holds(&[(0u32, 4u32)], &[5]));
    }

    pub(super) fn short(x: i32, y: i32) -> Violation {
        Violation {
            layer: 0,
            rect: rect(x, y, x + 10, y + 10),
            rule: Rule::Short,
            owners: [Some(Owner::Net(1)), Some(Owner::Net(2))],
            measure: None,
        }
    }

    #[test]
    fn a_net_is_split_into_a_plan_per_component_of_the_metal_it_loses() {
        use super::plans_of;
        // Two wires of one net cross the window 1000 to 2000, one at y = 500 and one at y = 900:
        // two components, each with its own two terminals where its metal leaves the window.
        let (i, _) = with_sets();
        let pins = Pins::plain(&i);
        let g = NetGeom {
            wires: vec![
                (wire(0, at(500, 500), at(2500, 500)), 0),
                (wire(0, at(500, 900), at(2500, 900)), 1),
            ],
            vias: Vec::new(),
        };
        let r = rect(1000, 0, 2000, 2000);
        let whole = with_kit(|k| plan_of(k, &i, &pins, &g, 0, r)).unwrap();
        assert_eq!(whole.terms.len(), 4);
        let plans = with_kit(|k| plans_of(k, &i, &pins, &g, 0, r));
        assert_eq!(plans.len(), 2, "{plans:?}");
        let at_of = |p: &RipPlan| -> Vec<(i32, i32)> {
            let mut v: Vec<_> = p.terms.iter().map(|t| (t.1.x, t.1.y)).collect();
            v.sort_unstable();
            v
        };
        assert_eq!(at_of(&plans[0]), [(1000, 500), (2000, 500)]);
        assert_eq!(at_of(&plans[1]), [(1000, 900), (2000, 900)]);
        assert_eq!(
            (plans[0].remove_wires.clone(), plans[1].remove_wires.clone()),
            (vec![0], vec![1])
        );
        // Each terminal is a part of its own: all of them are joined inside the clip.
        assert_eq!(plans[0].groups, [0, 1]);
        // Their outside parts are those of their own wire.
        assert_eq!(plans[0].keep.len(), 2);
        assert_eq!(plans[0].lost, [0]);
        // A wire that joins them makes one component.
        let joined = NetGeom {
            wires: vec![
                (wire(0, at(500, 500), at(2500, 500)), 0),
                (wire(0, at(500, 900), at(2500, 900)), 1),
                (wire(1, at(1500, 500), at(1500, 900)), 2),
            ],
            vias: vec![
                (
                    RoutedVia {
                        via: 0,
                        at: at(1500, 500),
                    },
                    10,
                ),
                (
                    RoutedVia {
                        via: 0,
                        at: at(1500, 900),
                    },
                    13,
                ),
            ],
        };
        let one = with_kit(|k| plans_of(k, &i, &pins, &joined, 0, r));
        assert_eq!(one.len(), 1, "{one:?}");
        assert_eq!(one[0].terms.len(), 4);
    }

    #[test]
    fn a_wire_that_a_clip_meets_in_part_is_cut_at_its_edges_and_the_metal_stays_the_same() {
        use super::cut_wires;
        use sc_drc::{Scope, Store};
        let (i, _) = with_sets();
        let w = wire(0, at(500, 500), at(9500, 500));
        let mut g = vec![NetGeom {
            wires: vec![(w, 0)],
            vias: Vec::new(),
        }];
        // Two clips: 1000 to 2000 and 4000 to 5000, and one that the wire does not reach.
        let rects = [
            rect(1000, 0, 2000, 2000),
            rect(4000, 0, 5000, 2000),
            rect(1000, 2000, 2000, 4000),
        ];
        with_kit(|k| {
            let shapes = vec![super::wire_shape(k, &w, 9)];
            let tech = std::sync::Arc::new(Tech::new(&[], &[], 1000, 1).0);
            let mut e = Store::build(tech, shapes, Scope::Routed).unwrap();
            cut_wires(k, &i, &mut e, &mut g, &[0], &rects);
            let xs: Vec<(i32, i32)> = g[0].wires.iter().map(|x| (x.0.a.x, x.0.b.x)).collect();
            assert_eq!(
                xs,
                [
                    (500, 1000),
                    (1000, 2000),
                    (2000, 4000),
                    (4000, 5000),
                    (5000, 9500)
                ]
            );
            // The new shapes come after the old one and ascend; the old one is gone.
            let ids: Vec<u32> = g[0].wires.iter().map(|x| x.1).collect();
            assert!(
                ids.windows(2).all(|p| p[0] < p[1]) && ids[0] >= 1,
                "{ids:?}"
            );
            assert_eq!(e.live_shapes(), 5);
            // Every piece is now inside or outside each clip: a plan keeps no outside part.
            let pins = Pins::plain(&i);
            for r in rects {
                for p in super::plans_of(k, &i, &pins, &g[0], 0, r) {
                    assert!(p.keep.is_empty(), "{p:?}");
                }
            }
        });
    }

    #[test]
    fn the_prices_of_a_row_are_its_costs_and_the_ratio_of_its_fixed_cost() {
        use super::super::strategy::TABLE;
        use super::super::window::FIXED_ONE;
        use super::prices_of;
        let o = base_options();
        // Row 3: a conflict costs 8 pitches of detour (16 units each) for a pad of an access
        // point, a fixed shape twice that, and a step costs its length times one plus the
        // multiples of its flags: 8 for the metal of a net, 16 for a shape that is no net, 32 for
        // a marker; a via is four pitches long.
        let p = prices_of(&o, &TABLE[3]);
        assert_eq!((p.short, p.space), (128, 128));
        assert_eq!(p.fixed, 2 * FIXED_ONE);
        assert_eq!(
            (p.per_length, p.drc, p.fixed_mult, p.marker),
            (true, 8, 16, 32)
        );
        assert_eq!(p.via, 4 * 16);
        // Row 10: 16 and 24 give 3/2; row 20: 32 and 80 give 5/2; the last row 512 and 800.
        assert_eq!(prices_of(&o, &TABLE[10]).fixed, 3 * FIXED_ONE / 2);
        assert_eq!(prices_of(&o, &TABLE[20]).fixed, 5 * FIXED_ONE / 2);
        let last = prices_of(&o, &TABLE[64]);
        assert_eq!((last.short, last.fixed), (512 * 16, 100));
        assert_eq!((last.drc, last.fixed_mult, last.marker), (512, 800, 512));
        // A step against the direction of a layer or off the tracks costs one plus the grid cost
        // (3) times its length, whatever the first-pass factor; the factor 0 keeps them off.
        assert_eq!((p.across, p.off_track), (0, 1));
        let off = DetailedOptions {
            wrong_way_factor: 12,
            ..o
        };
        assert_eq!(prices_of(&off, &TABLE[3]).across, 3);
        assert_eq!(prices_of(&off, &TABLE[64]).off_track, 3);
        assert_eq!(Prices::of(&off).across, 12);
        assert_eq!(Prices::of(&off).off_track, 13);
        // The guides cost a wire outside them in the first three rows only (`followGuide`).
        let guided = DetailedOptions {
            outside_guide: 4,
            ..o
        };
        for (k, row) in TABLE.iter().enumerate().take(3) {
            assert_eq!(prices_of(&guided, row).outside, 4, "row {k}");
        }
        for k in [3, 17, 64] {
            assert_eq!(prices_of(&guided, &TABLE[k]).outside, 0, "row {k}");
        }
        // A via off the guide pays the guide factor of its length in those rows, and nothing in
        // the others.
        for (k, row) in TABLE.iter().enumerate().take(3) {
            assert_eq!(prices_of(&guided, row).off_guide_via, 4 * 4 * 16, "row {k}");
        }
        for k in [3, 17, 64] {
            assert_eq!(prices_of(&guided, &TABLE[k]).off_guide_via, 0, "row {k}");
        }
    }

    /// Options with every price 1.
    pub(super) fn base_options() -> DetailedOptions {
        DetailedOptions {
            outside_guide: 0,
            wrong_way_factor: 0,
            access_points: true,
            access_cost: 0,
            repair_access: false,
            stall: crate::detailed::stall::StallRule::OFF,
            iterations: 7,
        }
    }

    #[test]
    fn a_clip_runs_when_a_violation_is_within_the_safe_distance_and_every_clip_runs_at_first() {
        use super::super::strategy::TABLE;
        use super::{MarkerIndex, clip_windows};
        let run = |row: usize, v: &[Violation], every: bool| {
            with_kit(|kit| {
                let ms: Vec<Marker> = v.iter().map(|x| (x.layer, x.rect)).collect();
                let ix = MarkerIndex::new(kit, &ms);
                clip_windows(kit, &TABLE[row], v, &ix, every)
                    .iter()
                    .map(|w| (w.lo, w.hi, w.viols.clone()))
                    .collect::<Vec<_>>()
            })
        };
        // Row 3: clips of 7 GCells from the edge, so columns 0 to 6 and 7 to 9 (2000 DBU each).
        let one = [short(10_100, 10_100)];
        assert_eq!(run(3, &one, false), [((0, 0), (6, 6), vec![0])]);
        // A violation 400 DBU left of the clip that starts at 14 000 counts for it, too, but is no
        // marker inside it: the clip runs and holds none.
        let near = [short(13_590, 10_100)];
        assert_eq!(
            run(3, &near, false),
            [((0, 0), (6, 6), vec![0]), ((7, 0), (9, 6), vec![])]
        );
        // 600 DBU away is too far.
        let far = [short(13_380, 10_100)];
        assert_eq!(run(3, &far, false), [((0, 0), (6, 6), vec![0])]);
        // The offset of row 4 moves the edge to column 6.
        assert_eq!(run(4, &one, false), [((0, 0), (5, 5), vec![0])]);
        // With `every` the clips without a violation run too: four in row 3.
        assert_eq!(run(3, &one, true).len(), 4);
        assert_eq!(run(3, &[], false).len(), 0);
        assert_eq!(run(3, &[], true).len(), 4);
    }

    /// The graph of one window over `kit`, a wire track on every row and column.
    fn graph_of(kit: &Kit<'_>) -> super::super::graph::WindowGraph {
        use super::super::graph::{LayerUse, WindowGraph};
        let uses: Vec<LayerUse> = (0..2)
            .map(|_| LayerUse {
                forced: Vec::new(),
                coords: Vec::new(),
            })
            .collect();
        WindowGraph::build(kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses)
    }

    #[test]
    fn markers_binned_by_cell_raise_the_counts_of_one_marker_at_a_time() {
        use super::{mark_objects, zero_extra};
        with_kit(|kit| {
            let i = input();
            let g = graph_of(kit);
            let area = rect(0, 0, 2000, 2000);
            // Three nets with wires on many lines, and markers over several of them.
            let metal: Vec<_> = (0..3)
                .map(|n| {
                    let wires = (0..6)
                        .map(|k| {
                            let y = 100 + 300 * k + 100 * n;
                            wire(0, at(100 + 50 * n, y), at(1500 + 100 * k, y))
                        })
                        .collect();
                    (wires, Vec::new())
                })
                .collect();
            let ms: Vec<(u16, super::Rect)> = (0..7)
                .map(|k| {
                    (
                        0u16,
                        rect(150 + 250 * k, 80 + 230 * k, 300 + 250 * k, 220 + 230 * k),
                    )
                })
                .collect();
            let ids = [0, 1, 2];
            let mut whole = zero_extra(&g);
            mark_objects(kit, &i, &g, &mut whole, &ms, &metal, &ids, area);
            let mut one_by_one = zero_extra(&g);
            for m in &ms {
                mark_objects(kit, &i, &g, &mut one_by_one, &[*m], &metal, &ids, area);
            }
            assert!(
                whole.wire.iter().any(|&v| v > 0),
                "the markers meet no wire"
            );
            assert_eq!(whole.wire, one_by_one.wire);
            assert_eq!(whole.on, one_by_one.on);
        });
    }

    #[test]
    fn a_marker_sits_on_the_grid_points_of_the_wire_under_it_and_decays_by_truncation() {
        use super::{decay, mark_objects, zero_extra};
        with_kit(|kit| {
            let i = input();
            let g = graph_of(kit);
            let area = rect(0, 0, 2000, 2000);
            let metal = vec![(vec![wire(0, at(300, 500), at(1300, 500))], Vec::new())];
            let counts = |e: &super::Extra| -> Vec<u32> {
                e.wire.iter().copied().filter(|&v| v > 0).collect()
            };
            let mut e = zero_extra(&g);
            // A marker on the wire: the wire is 100 wide, the marker grown by that holds the two
            // vertical tracks 700 and 900 of its line.
            let m = [(0u16, rect(750, 450, 800, 550))];
            mark_objects(kit, &i, &g, &mut e, &m, &metal, &[0], area);
            assert_eq!(counts(&e), [10, 10]);
            // A thin marker holds one track after the first growth by the width, so it grows
            // again: the tracks 700 and 900 are in it then, as with the wide one.
            let mut thin = zero_extra(&g);
            let t = [(0u16, rect(760, 450, 770, 550))];
            mark_objects(kit, &i, &g, &mut thin, &t, &metal, &[0], area);
            assert_eq!(counts(&thin), [10, 10]);
            // A wire with one grid point under it gets that one after the growths run out, where
            // two were wanted.
            let short = vec![(vec![wire(0, at(650, 500), at(750, 500))], Vec::new())];
            let mut one = zero_extra(&g);
            let u = [(0u16, rect(690, 450, 710, 550))];
            mark_objects(kit, &i, &g, &mut one, &u, &short, &[0], area);
            assert_eq!(counts(&one), [10]);
            // The place of the marker is no place of the count: a marker beside the wire (not
            // meeting it) and one on another layer count for nothing.
            let mut other = zero_extra(&g);
            let off = [
                (0u16, rect(750, 700, 800, 800)),
                (2u16, rect(750, 450, 800, 550)),
            ];
            mark_objects(kit, &i, &g, &mut other, &off, &metal, &[0], area);
            assert_eq!(counts(&other), Vec::<u32>::new());
            // The same marker again adds 10, up to 255.
            mark_objects(kit, &i, &g, &mut e, &m, &metal, &[0], area);
            assert_eq!(counts(&e), [20, 20]);
            for _ in 0..30 {
                mark_objects(kit, &i, &g, &mut e, &m, &metal, &[0], area);
            }
            assert_eq!(counts(&e), [255, 255]);
            // A wire with an end outside the route box carries nothing.
            let mut cut = zero_extra(&g);
            mark_objects(
                kit,
                &i,
                &g,
                &mut cut,
                &m,
                &metal,
                &[0],
                rect(0, 0, 1000, 2000),
            );
            assert_eq!(counts(&cut), Vec::<u32>::new());
            // The count falls by one a reroute at 0.95 (10, 9, 8, ..., 1, 0) and is gone after
            // ten.
            let mut d = zero_extra(&g);
            mark_objects(kit, &i, &g, &mut d, &m, &metal, &[0], area);
            let mut seen = Vec::new();
            for _ in 0..10 {
                decay(&mut d, 0.95);
                seen.push(counts(&d).first().copied().unwrap_or(0));
            }
            assert_eq!(seen, [9, 8, 7, 6, 5, 4, 3, 2, 1, 0]);
        });
    }

    #[test]
    fn a_marker_over_an_access_via_raises_its_pin_node_once_per_net_and_decays() {
        use super::{decay, mark_objects, zero_extra};
        with_kit(|kit| {
            let p = |layer, r| Piece { layer, rect: r };
            let mut i = input();
            // An access via from below the range onto the first layer.
            i.vias.push(AccessVia {
                name: "mcon".to_owned(),
                default: true,
                generated: false,
                bottom: 5,
                cut: 6,
                top: 0,
                pieces: vec![
                    p(5, rect(-50, -50, 50, 50)),
                    p(6, rect(-30, -30, 30, 30)),
                    p(0, rect(-50, -50, 50, 50)),
                ],
            });
            let t = |x, y| Terminal {
                at: at(x, y),
                layer: 0,
                via: Some(1),
            };
            let mut g = graph_of(kit);
            let pins: Vec<u32> = [(500, 500), (900, 500), (1500, 1500)]
                .iter()
                .map(|&(x, y)| g.add_pin(kit, &i, 9, &t(x, y)).unwrap())
                .collect();
            let area = rect(0, 0, 2000, 2000);
            let via = |x, y| RoutedVia {
                via: 1,
                at: at(x, y),
            };
            let on = |e: &super::Extra| -> Vec<u32> {
                pins.iter()
                    .map(|&k| e.via[g.n_nodes as usize + k as usize])
                    .collect()
            };
            // A marker on the pad below the range of the first via, in the metal of the net: the
            // pin node carries it, and the grid sites do not.
            let metal = vec![(Vec::new(), vec![via(500, 500), via(900, 500)])];
            let mut e = zero_extra(&g);
            let m = [(5u16, rect(540, 450, 560, 550))];
            mark_objects(kit, &i, &g, &mut e, &m, &metal, &[9], area);
            assert_eq!(on(&e), [10, 0, 0]);
            assert!(e.via[..g.n_nodes as usize].iter().all(|&v| v == 0));
            // One marker over both vias of a net raises one of them.
            let mut one = zero_extra(&g);
            let both = [(5u16, rect(500, 450, 900, 550))];
            mark_objects(kit, &i, &g, &mut one, &both, &metal, &[9], area);
            assert_eq!(on(&one).iter().sum::<u32>(), 10);
            // A marker over a point the pin is not at raises nothing, nor does one on another
            // layer.
            let mut none = zero_extra(&g);
            let off = [
                (5u16, rect(1100, 450, 1200, 550)),
                (2u16, rect(500, 450, 600, 550)),
            ];
            mark_objects(kit, &i, &g, &mut none, &off, &metal, &[9], area);
            assert_eq!(on(&none), [0, 0, 0]);
            // A pin with no via in the metal (its via is a fixed shape): the marker over the via
            // raises its pin node all the same.
            let mut fixed = zero_extra(&g);
            let m3 = [(6u16, rect(1490, 1490, 1510, 1510))];
            mark_objects(
                kit,
                &i,
                &g,
                &mut fixed,
                &m3,
                &[(Vec::new(), Vec::new())],
                &[9],
                area,
            );
            assert_eq!(on(&fixed), [0, 0, 10]);
            // It decays like the others, by truncation.
            let mut d = zero_extra(&g);
            mark_objects(kit, &i, &g, &mut d, &m, &metal, &[9], area);
            let mut seen = Vec::new();
            for _ in 0..10 {
                decay(&mut d, 0.95);
                seen.push(on(&d)[0]);
            }
            assert_eq!(seen, [9, 8, 7, 6, 5, 4, 3, 2, 1, 0]);
        });
    }

    #[test]
    fn a_marker_sits_on_the_wrong_way_steps_of_the_wire_under_it() {
        use super::{mark_objects, zero_extra};
        with_kit(|kit| {
            let mut kit = kit.clone();
            kit.layers[0].wrong_way = true;
            let kit = &kit;
            let i = input();
            let mut g = graph_of(kit);
            g.finish(kit);
            let area = rect(0, 0, 2000, 2000);
            // A wire across the rows of the layer along the track 900, from row 500 to 1100.
            let metal = vec![(vec![wire(0, at(900, 500), at(900, 1100))], Vec::new())];
            let counts = |e: &super::Extra| -> Vec<u32> {
                e.across
                    .iter()
                    .flatten()
                    .copied()
                    .filter(|&v| v > 0)
                    .collect()
            };
            let mut e = zero_extra(&g);
            // The marker grown by the width holds one row, so it grows again to hold the rows 500,
            // 700 and 900: the step up from each of the three rows carries the marker.
            let m = [(0u16, rect(850, 650, 950, 750))];
            mark_objects(kit, &i, &g, &mut e, &m, &metal, &[0], area);
            assert_eq!(counts(&e), [10, 10, 10]);
            // A marker beside the wire, and a wire with an end outside the route box, carry none.
            let mut off = zero_extra(&g);
            let far = [(0u16, rect(1250, 650, 1350, 750))];
            mark_objects(kit, &i, &g, &mut off, &far, &metal, &[0], area);
            assert_eq!(counts(&off), Vec::<u32>::new());
            mark_objects(
                kit,
                &i,
                &g,
                &mut off,
                &m,
                &metal,
                &[0],
                rect(0, 0, 2000, 800),
            );
            assert_eq!(counts(&off), Vec::<u32>::new());
        });
    }

    #[test]
    fn a_marker_sits_on_one_via_of_each_net_and_never_stacks_on_a_via() {
        use super::{mark_objects, zero_extra};
        with_kit(|kit| {
            let i = input();
            let g = graph_of(kit);
            let area = rect(0, 0, 2000, 2000);
            let via = |x| RoutedVia {
                via: 0,
                at: at(x, 500),
            };
            // Net 0 has two vias under the marker, net 1 one.
            let metal = vec![
                (Vec::new(), vec![via(700), via(900)]),
                (Vec::new(), vec![via(500)]),
            ];
            let counts = |e: &super::Extra| e.via.iter().filter(|&&v| v > 0).count();
            let mut e = zero_extra(&g);
            let m = [(0u16, rect(450, 450, 950, 550))];
            mark_objects(kit, &i, &g, &mut e, &m, &metal, &[0, 1], area);
            assert_eq!(counts(&e), 2, "one via of each net");
            assert!(e.via.iter().all(|&v| v == 0 || v == 10));
            // The same marker again: the sites with a count do not rise.
            mark_objects(kit, &i, &g, &mut e, &m, &metal, &[0, 1], area);
            assert!(e.via.iter().all(|&v| v == 0 || v == 10), "{:?}", e.via);
        });
    }

    #[test]
    fn a_violation_in_the_gap_beside_a_wire_gets_the_box_of_the_wire_and_one_away_gets_none() {
        use super::off_guide_boxes;
        with_kit(|kit| {
            let i = input();
            // A wire on `m1` along y = 500 from x 300 to 1300, its metal 450 to 550 high, and a
            // via at its end.
            let g = NetGeom {
                wires: vec![(wire(0, at(300, 500), at(1300, 500)), 40)],
                vias: vec![(
                    RoutedVia {
                        via: 0,
                        at: at(1300, 500),
                    },
                    50,
                )],
            };
            let store = [g];
            let v = |layer: u16, r: Rect| Violation {
                layer,
                rect: r,
                rule: Rule::MetalSpacing,
                owners: [Some(Owner::Net(9)), Some(Owner::Net(8))],
                measure: None,
            };
            // The gap above the wire, 550 to 650: its centre line is 50 away, its metal touches.
            let gap = off_guide_boxes(kit, &i, &store, &[0], &v(0, rect(600, 550, 700, 650)));
            assert_eq!(gap, [rect(0, 0, 4000, 2000)]);
            // Beside the metal by one DBU: nothing.
            let apart = off_guide_boxes(kit, &i, &store, &[0], &v(0, rect(600, 551, 700, 650)));
            assert_eq!(apart, Vec::<Rect>::new());
            // On another layer: nothing.
            let other = off_guide_boxes(kit, &i, &store, &[0], &v(2, rect(600, 550, 700, 650)));
            assert_eq!(other, Vec::<Rect>::new());
            // At the pad of the via (on its upper layer 2): the wire that ends at the via.
            let pad = off_guide_boxes(kit, &i, &store, &[0], &v(2, rect(1340, 450, 1400, 550)));
            assert_eq!(pad, [rect(0, 0, 4000, 2000)]);
            // A net that is not named gives none.
            let none = off_guide_boxes(kit, &i, &store, &[], &v(0, rect(600, 550, 700, 650)));
            assert_eq!(none, Vec::<Rect>::new());
        });
    }

    #[test]
    fn a_member_not_routed_yet_marks_the_via_where_its_pin_is_whole_and_no_metal() {
        use super::super::graph::{LayerUse, WindowGraph};
        use super::super::window::{Prices, Router};
        // Member 0 (owner 9) has a wire and its pin at a point other than the one of the input;
        // member 1 (owner 10) is the net being routed.
        let mut i = input();
        i.nets[0].terminals = vec![Terminal {
            at: at(900, 500),
            layer: 0,
            via: Some(0),
        }];
        let now = Terminal {
            at: at(1500, 500),
            layer: 0,
            via: Some(0),
        };
        let wire = RoutedWire {
            layer: 0,
            a: at(300, 500),
            b: at(1700, 500),
        };
        let marks = |f: &dyn Fn(&mut Router<'_>)| {
            with_kit(|kit| {
                let uses: Vec<LayerUse> = (0..2)
                    .map(|_| LayerUse {
                        forced: Vec::new(),
                        coords: Vec::new(),
                    })
                    .collect();
                let rect = rect(0, 0, 2000, 2000);
                let graph = WindowGraph::build(kit, rect, (0, 0), (1, 1), &uses);
                let mut router = Router {
                    kit,
                    input: &i,
                    graph,
                    prices: Prices {
                        via: 0,
                        short: 0,
                        space: 0,
                        fixed: 1,
                        outside: 0,
                        across: 0,
                        off_track: 1,
                        off_guide_via: 0,
                        access: 0,
                        per_length: false,
                        drc: 0,
                        marker: 0,
                        fixed_mult: 0,
                    },
                    rect,
                };
                f(&mut router);
                let m = &router.graph.marks;
                (
                    m.wire_short.clone(),
                    m.wire_space.clone(),
                    m.via_short.clone(),
                    m.via_space.clone(),
                )
            })
        };
        let whole = rect(0, 0, 2000, 2000);
        let others = |placed: &'static [bool]| {
            marks(&|r: &mut Router<'_>| {
                super::super::repair::mark_others(
                    r,
                    &[9, 10],
                    &[(vec![wire], Vec::new()), (Vec::new(), Vec::new())],
                    &[vec![(0, now)], Vec::new()],
                    placed,
                    1,
                    whole,
                );
            })
        };
        // Not placed: what the preferred via alone marks (both pads and the cut), in every table.
        let via_only = marks(&|r: &mut Router<'_>| {
            let part = PieceRoute {
                vias: vec![RoutedVia {
                    via: 0,
                    at: at(1500, 500),
                }],
                ..PieceRoute::default()
            };
            mark_route(r, &part, 9);
        });
        assert!(
            via_only.0.contains(&9) && via_only.2.contains(&9),
            "the via marks nothing"
        );
        assert_eq!(others(&[false, true]), via_only);
        // Placed, the wire and the pad of the point it is at are marked too.
        let placed = others(&[true, true]);
        assert_ne!(placed.0, via_only.0);
        assert_ne!(placed.1, via_only.1);
    }

    #[test]
    fn the_incremental_marks_equal_the_base_and_every_other_member_marked_again() {
        use super::super::graph::{LayerUse, Sink, WindowGraph};
        use super::super::incr::ClipMarks;
        use super::super::window::{Prices, Router};
        let i = input();
        with_kit(|kit| {
            let uses: Vec<LayerUse> = (0..2)
                .map(|_| LayerUse {
                    forced: Vec::new(),
                    coords: Vec::new(),
                })
                .collect();
            let area = rect(0, 0, 2000, 2000);
            let mut graph = WindowGraph::build(kit, area, (0, 0), (1, 1), &uses);
            // The base: a shape of another net.
            graph.mark_metal(kit, 0, rect(100, 900, 1900, 1000), 77);
            let mut router = Router {
                kit,
                input: &i,
                graph,
                prices: Prices {
                    via: 0,
                    short: 0,
                    space: 0,
                    fixed: 1,
                    outside: 0,
                    across: 0,
                    off_track: 1,
                    off_guide_via: 0,
                    access: 0,
                    per_length: false,
                    drc: 0,
                    marker: 0,
                    fixed_mult: 0,
                },
                rect: area,
            };
            let base = router.graph.marks.clone();
            // Members 0 and 1 are pieces of one net.
            let ids = [9u32, 9, 10, 11];
            let w = |l, y: i32, a: i32, b: i32| RoutedWire {
                layer: l,
                a: at(a, y),
                b: at(b, y),
            };
            let v = |x: i32, y: i32| RoutedVia {
                via: 0,
                at: at(x, y),
            };
            let mut current: Vec<(Vec<RoutedWire>, Vec<RoutedVia>)> = vec![
                (vec![w(0, 500, 300, 1700)], vec![v(1700, 500)]),
                (vec![w(0, 520, 1000, 1500)], Vec::new()),
                (vec![w(0, 480, 200, 1200), w(0, 900, 100, 600)], Vec::new()),
                (Vec::new(), Vec::new()),
            ];
            let mut access: Vec<Vec<(u32, Terminal)>> = vec![
                Vec::new(),
                Vec::new(),
                Vec::new(),
                vec![(
                    0,
                    Terminal {
                        at: at(800, 700),
                        layer: 0,
                        via: Some(0),
                    },
                )],
            ];
            let mut placed = vec![true, true, true, false];
            let near = rect(0, 0, 2000, 2000);
            let mut clip = ClipMarks::new(4);
            let steps: [(usize, Option<usize>); 8] = [
                (0, None),
                (2, None),
                (3, Some(3)),
                (1, Some(2)),
                (1, None),
                (3, Some(0)),
                (0, Some(1)),
                (2, None),
            ];
            for (n, (k, change)) in steps.into_iter().enumerate() {
                clip.leave_out(&mut router, &base, &ids, k, &mut |r, j| {
                    super::mark_member(r, &ids, &current, &access, &placed, j, near);
                });
                let mut want = base.clone();
                std::mem::swap(&mut router.graph.marks, &mut want);
                super::mark_others(&mut router, &ids, &current, &access, &placed, k, near);
                std::mem::swap(&mut router.graph.marks, &mut want);
                assert!(
                    router.graph.marks.same_cells(&want),
                    "step {n}: member {k} left out"
                );
                assert_eq!(router.graph.marks.sink, Sink::Touch);
                // The search of `k` writes its own tree into the marks.
                let part = PieceRoute {
                    wires: vec![w(0, 700, 100, 1900)],
                    vias: vec![v(1000, 700)],
                    ..PieceRoute::default()
                };
                mark_route(&mut router, &part, ids[k]);
                // Then the metal of a member changes.
                if let Some(c) = change {
                    placed[c] = true;
                    current[c] = (vec![w(0, 540 + 20 * n as i32, 100, 900)], vec![v(900, 300)]);
                    access[c].clear();
                    clip.changed(c);
                }
            }
            // The check can fail: marks that were not put back differ.
            let mut broken = router.graph.marks.clone();
            broken.set(
                super::super::graph::slot(super::super::graph::WIRE_SPACE, 0),
                5,
            );
            assert!(!broken.same_cells(&router.graph.marks));
        });
    }

    mod edits {
        use craft_db::library::{Direction, Layer, LayerKind, LayerRules};
        use sc_drc::{Class, Engine, Owner, Rule, Scope, Shape, Tech, Violation};

        use super::{at, rect};
        use crate::detailed::repair::{
            edit_with_parts, in_parts, layers_of, markers_of, now_in, parts_of, try_edit,
        };

        fn tech() -> Tech {
            let l = |name: &str, kind, direction| Layer {
                masks: None,
                name: name.to_owned(),
                kind,
                direction,
                pitch: at(200, 200),
                offset: at(0, 0),
                width: 100,
                r_kohm_per_um: None,
                c_ff_per_um: None,
                via_r_kohm: None,
            };
            let layers = [
                l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
                l("v1", LayerKind::Cut, None),
                l("m2", LayerKind::Routing, Some(Direction::Vertical)),
            ];
            let mut rules = vec![LayerRules::default(); 3];
            rules[0].area_um2 = Some(0.05);
            Tech::new(&layers, &rules, 1000, 1).0
        }

        fn wire(net: u32, x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
            Shape {
                layer: 0,
                owner: Owner::Net(net),
                rect: rect(x0, y0, x1, y1),
                class: Class::Routed,
                mask: None,
            }
        }

        const WIN: craft_core::geom::Rect = craft_core::geom::Rect {
            lo: craft_core::geom::Point {
                x: -100_000,
                y: -100_000,
            },
            hi: craft_core::geom::Point {
                x: 100_000,
                y: 100_000,
            },
        };

        fn live(e: &Engine, ids: &[u32]) -> Vec<craft_core::geom::Rect> {
            ids.iter().map(|&s| e.shapes[s as usize].rect).collect()
        }

        fn sorted(mut v: Vec<Violation>) -> Vec<Violation> {
            sc_drc::violation::canonical(&mut v);
            v
        }

        #[test]
        fn the_layers_of_an_edit_follow_the_cut_neighbours_of_the_checker() {
            let t = tech();
            assert_eq!(layers_of(&t, 0), [0, 1]);
            assert_eq!(layers_of(&t, 1), [1, 0, 2]);
            assert_eq!(layers_of(&t, 2), [2, 1]);
        }

        #[test]
        fn an_edit_of_a_cut_layer_checks_the_layer_that_reports_its_pairs() {
            use craft_db::library::{CutClassRef, CutSpacingTable, CutTableEntry, CutTableLayer};
            let names = ["m1", "v1", "m2", "v2", "m3"];
            let t = tech();
            let layers: Vec<Layer> = (0..5)
                .map(|k| Layer {
                    name: names[k].to_owned(),
                    ..Layer {
                        masks: None,
                        name: String::new(),
                        kind: t.layers[k % 2].kind,
                        direction: None,
                        pitch: at(200, 200),
                        offset: at(0, 0),
                        width: 100,
                        r_kohm_per_um: None,
                        c_ff_per_um: None,
                        via_r_kohm: None,
                    }
                })
                .collect();
            let all = CutClassRef {
                class: CutClassRef::ALL,
                edge: None,
            };
            let mut rules = vec![LayerRules::default(); 5];
            rules[3].cut_spacing_tables.push(CutSpacingTable {
                default: None,
                same: None,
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
                    spacing1: Some(100),
                    spacing2: Some(100),
                }],
            });
            let t = Tech::new(&layers, &rules, 1000, 1).0;
            // The lower cut layer and the metal below it reach the layer of the table; the
            // layers above the pair do not reach the lower one.
            assert_eq!(layers_of(&t, 1), [1, 0, 2, 3]);
            assert_eq!(layers_of(&t, 0), [0, 1, 3]);
            assert_eq!(layers_of(&t, 2), [2, 1, 3]);
            assert_eq!(layers_of(&t, 3), [3, 2, 4]);
            let v = |rule| Violation {
                layer: 3,
                rect: rect(0, 0, 10, 10),
                rule,
                owners: [None, None],
                measure: None,
            };
            let of = |rule| markers_of(&t, &v(rule)).map(|m| m.0).collect::<Vec<_>>();
            assert_eq!(of(sc_drc::Rule::CutLayerSpacing), [3, 1]);
            assert_eq!(of(sc_drc::Rule::CutSpacing), [3]);
        }

        #[test]
        fn the_parts_of_an_edit_of_the_metal_check_the_pairs_it_changes() {
            use craft_db::library::{CutClassRef, CutSpacingTable, CutTableEntry, CutTableLayer};
            let t = tech();
            let layers: Vec<Layer> = ["m1", "v1", "m2", "v2", "m3"]
                .iter()
                .enumerate()
                .map(|(k, name)| Layer {
                    masks: None,
                    name: (*name).to_owned(),
                    kind: t.layers[k % 2].kind,
                    direction: None,
                    pitch: at(200, 200),
                    offset: at(0, 0),
                    width: 100,
                    r_kohm_per_um: None,
                    c_ff_per_um: None,
                    via_r_kohm: None,
                })
                .collect();
            let all = CutClassRef {
                class: CutClassRef::ALL,
                edge: None,
            };
            for (metal, side) in [
                (4u16, None),
                (2, Some(craft_db::library::EnclosureSide::Below)),
            ] {
                let mut rules = vec![LayerRules::default(); 5];
                rules[3].cut_spacing_tables.push(CutSpacingTable {
                    default: None,
                    same: None,
                    same_mask: false,
                    layer: Some(CutTableLayer {
                        layer: craft_core::id::LayerId::new(1),
                        no_stack: false,
                        non_zero_enclosure: false,
                        except_enclosure: Some(craft_db::library::CutExceptEnclosure {
                            enclosure: 0,
                            side,
                        }),
                    }),
                    center_to_center: Vec::new(),
                    center_and_edge: None,
                    prl: None,
                    cols: vec![all],
                    rows: vec![all],
                    entries: vec![CutTableEntry {
                        spacing1: Some(100),
                        spacing2: Some(100),
                    }],
                });
                let t = Tech::new(&layers, &rules, 1000, 1).0;
                let shape = |layer, n, r| Shape {
                    layer,
                    owner: Owner::Net(n),
                    rect: r,
                    class: Class::Routed,
                    mask: None,
                };
                let base = vec![
                    shape(1, 1, rect(0, 20, 60, 80)),
                    shape(3, 2, rect(130, 20, 190, 80)),
                    shape(metal, 2, rect(130, 0, 800, 100)),
                ];
                let (mut e, _) = Engine::build(t, base, Scope::Routed).unwrap();
                assert_eq!(e.check_region(WIN), []);
                let add = shape(metal, 2, rect(20, -5, 240, 105));
                let (_, parts) = edit_with_parts(&mut e, &[], &[add], 1, WIN);
                let now = now_in(&e, &parts, WIN);
                let rules: Vec<_> = now.iter().map(|v| (v.rule, v.layer)).collect();
                assert_eq!(rules, [(sc_drc::Rule::CutLayerSpacing, 3)], "{metal}");
                assert_eq!(now, e.check_region(WIN));
            }
        }

        #[test]
        fn a_part_of_a_neighbour_layer_is_grown_by_the_halo_of_that_layer() {
            let t = tech();
            // The cut layer has a wider halo than m1: a shape of m1 is checked on the cut layer
            // over the halo of the cut layer.
            let mut rules = vec![LayerRules::default(); 3];
            rules[0].spacing.push(craft_db::library::Spacing {
                min: 50,
                rule: craft_db::library::SpacingRule::Plain,
            });
            rules[1].spacing.push(craft_db::library::Spacing {
                min: 300,
                rule: craft_db::library::SpacingRule::Cut {
                    center_to_center: false,
                    same_net: false,
                    kind: craft_db::library::CutSpacing::Plain,
                },
            });
            let layers: Vec<Layer> = t
                .layers
                .iter()
                .map(|x| Layer {
                    masks: None,
                    name: x.name.clone(),
                    kind: x.kind,
                    direction: None,
                    pitch: at(200, 200),
                    offset: at(0, 0),
                    width: 100,
                    r_kohm_per_um: None,
                    c_ff_per_um: None,
                    via_r_kohm: None,
                })
                .collect();
            let t = Tech::new(&layers, &rules, 1000, 1).0;
            let (h0, h1) = (t.halo(0), t.halo(1));
            assert!(h1 > h0, "{h0} {h1}");
            let parts = parts_of(&t, 1, WIN, [(0u16, rect(0, 0, 100, 100))].into_iter());
            let on = |l: u16| parts.iter().find(|p| p.1 == l).unwrap().0;
            // The region of the cut layer reaches over its own halo, the one of the metal over
            // its halo.
            assert!(
                on(1).lo.x <= -h1 && on(0).lo.x <= -h0 && on(0).lo.x > -h1,
                "{parts:?}"
            );
        }

        #[test]
        fn the_check_of_an_edit_agrees_with_a_full_check_when_a_small_polygon_is_left_behind() {
            let t = tech();
            // Net 1: a long wire with a stub below it. The edit removes the wire; the stub is a
            // polygon of its own then, too small, with its anchor far from the wire's ends and
            // outside the box of the new shape.
            let wire_r = wire(1, 0, 0, 5000, 100);
            let stub = wire(1, 2000, -400, 2100, 0);
            let (mut e, _) = Engine::build(
                t.clone(),
                vec![wire_r, stub, wire(2, 0, 1000, 5000, 1100)],
                Scope::Routed,
            )
            .unwrap();
            let mut viol = e.check_region(WIN);
            assert_eq!(viol, Vec::<Violation>::new());
            let add = [wire(1, 8000, 0, 8100, 600)];
            let (ids, area) = edit_with_parts(&mut e, &[0], &add, 25, WIN);
            let now = now_in(&e, &area, WIN);
            viol.retain(|v| !in_parts(&area, v));
            viol.extend(now);
            let full = e.check_region(WIN);
            assert_eq!(full.len(), 1);
            assert_eq!(full[0].rule, Rule::MinArea);
            assert_eq!(sorted(viol.clone()), full);
            // The wire goes back: the stub joins it again.
            let (_, area) = edit_with_parts(&mut e, &ids, &[wire_r], 25, WIN);
            let now = now_in(&e, &area, WIN);
            viol.retain(|v| !in_parts(&area, v));
            viol.extend(now);
            let full = e.check_region(WIN);
            assert!(full.is_empty(), "{full:?}");
            assert_eq!(sorted(viol), full);
        }

        fn rects_of(e: &Engine) -> Vec<craft_core::geom::Rect> {
            let mut r: Vec<_> = e
                .shapes
                .iter()
                .zip(&e.shape_alive)
                .filter(|x| *x.1)
                .map(|x| x.0.rect)
                .collect();
            r.sort_unstable();
            r
        }

        #[test]
        fn a_worse_reroute_stays_in_keep_mode_and_the_list_follows_it() {
            let t = tech();
            let old = [wire(1, 0, 0, 1000, 100)];
            let other = wire(2, 0, 300, 1000, 400);
            let (mut e, _) = Engine::build(t.clone(), vec![old[0], other], Scope::Routed).unwrap();
            let mut viol = e.check_region(WIN);
            assert_eq!(viol, Vec::<Violation>::new());
            let mut mine = vec![0u32];
            let always = |_: &mut Engine| true;
            // A wire that runs into the other net: a short, so worse; keep mode keeps it.
            let bad = [wire(1, 0, 0, 1000, 350)];
            let tried = try_edit(
                &mut e, &mut mine, &bad, &old, &mut viol, 25, WIN, true, &always,
            )
            .unwrap();
            assert!(tried.kept);
            assert_eq!(viol.len(), 1);
            assert_eq!(viol[0].rule, Rule::Short);
            assert_eq!(live(&e, &mine), [bad[0].rect]);
            assert_eq!(e.check_region(WIN), viol);
        }

        #[test]
        fn a_worse_edit_puts_the_old_shapes_back_and_a_better_one_stays() {
            let t = tech();
            let old = [wire(1, 0, 0, 1000, 100)];
            let other = wire(2, 0, 300, 1000, 400);
            let (mut e, _) = Engine::build(t.clone(), vec![old[0], other], Scope::Routed).unwrap();
            let mut viol = e.check_region(WIN);
            assert_eq!(viol, Vec::<Violation>::new());
            let before = (rects_of(&e), e.check_region(WIN));
            let mut mine = vec![0u32];
            let always = |_: &mut Engine| true;
            // A wire that runs into the other net: a short, so worse.
            let bad = [wire(1, 0, 0, 1000, 350)];
            let tried = try_edit(
                &mut e, &mut mine, &bad, &old, &mut viol, 25, WIN, false, &always,
            )
            .unwrap();
            assert!(!tried.kept);
            assert_eq!(tried.now.len(), 1);
            assert_eq!(tried.now[0].rule, Rule::Short);
            assert_eq!(viol, Vec::<Violation>::new());
            assert_eq!((rects_of(&e), e.check_region(WIN)), before);
            assert_eq!(live(&e, &mine), [old[0].rect]);
            // From the short to a clean wire: better, so it stays and the list is updated.
            let (back, _, _) = e.edit(&mine, &bad);
            mine = back;
            viol = e.check_region(WIN);
            assert_eq!(viol.len(), 1);
            let tried = try_edit(
                &mut e, &mut mine, &old, &bad, &mut viol, 25, WIN, false, &always,
            )
            .unwrap();
            assert!(tried.kept);
            assert_eq!(tried.now, Vec::<Violation>::new());
            assert_eq!(viol, Vec::<Violation>::new());
            assert_eq!(live(&e, &mine), [old[0].rect]);
            assert_eq!(e.check_region(WIN), Vec::<Violation>::new());
            // A compaction that fails gives no result.
            let fail = |_: &mut Engine| false;
            assert!(
                try_edit(
                    &mut e, &mut mine, &bad, &old, &mut viol, 25, WIN, false, &fail
                )
                .is_none()
            );
        }
    }
}

#[cfg(test)]
mod parity_tests {
    use super::super::strategy::{TABLE, clips};
    use super::parity;

    #[test]
    fn clips_of_one_colour_have_a_gcell_between_them_in_every_row_and_on_every_grid() {
        for (nx, ny) in [(23, 17), (8, 8), (7, 3), (2, 2), (40, 5)] {
            for (k, row) in TABLE.iter().enumerate() {
                let list = clips(row, nx, ny);
                let rows = list
                    .first()
                    .map_or(1, |f| list.iter().take_while(|c| c.0.0 == f.0.0).count());
                for (a, ca) in list.iter().enumerate() {
                    for (b, cb) in list.iter().enumerate().skip(a + 1) {
                        if parity(a, rows) != parity(b, rows) {
                            continue;
                        }
                        let apart = cb.0.0 > ca.1.0 + 1
                            || ca.0.0 > cb.1.0 + 1
                            || cb.0.1 > ca.1.1 + 1
                            || ca.0.1 > cb.1.1 + 1;
                        assert!(apart, "row {k} grid {nx}x{ny}: clips {a} and {b} touch");
                    }
                }
            }
        }
    }

    #[test]
    fn the_colour_is_the_parity_of_the_column_and_of_the_row() {
        // Three rows per column: clips 0..3 are column 0, 3..6 column 1.
        let colours: Vec<u32> = (0..9).map(|i| parity(i, 3)).collect();
        assert_eq!(colours, [0, 1, 0, 2, 3, 2, 0, 1, 0]);
    }
}

#[cfg(test)]
mod order_tests {
    //! The entries of the queue of a clip and their order.
    use super::super::strategy::RipUp;
    use super::{Entry, batch, empty_order, skip_clean, update_entries};
    use craft_core::geom::{Point, Rect};

    fn e(net: usize, stamp: u32, checking: Option<usize>) -> Entry {
        Entry {
            route: true,
            net,
            stamp,
            checking,
        }
    }

    fn box_of(w: i32, h: i32) -> Rect {
        Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: w, y: h },
        }
    }

    #[test]
    fn the_aggressor_is_routed_and_the_victim_checked_and_a_fixed_aggressor_leaves_the_net_to_route()
     {
        use sc_drc::{Owner, Rule, Violation};
        let mark = |a: Option<Owner>, b: Option<Owner>| Violation {
            layer: 0,
            rect: Rect {
                lo: Point { x: 0, y: 0 },
                hi: Point { x: 10, y: 10 },
            },
            rule: Rule::Short,
            owners: [a, b],
            measure: None,
        };
        let net = |id| Some(Owner::Net(id));
        // Members 0..3 are the nets 40, 30, 20 and 10.
        let (ids, live, tries) = ([40, 30, 20, 10], [true; 4], [1u32, 2, 3, 4]);
        let en = |net, route, stamp, checking| Entry {
            net,
            route,
            stamp,
            checking,
        };
        // The check of member 0 found a short with the net 30: that net is the aggressor and is
        // routed, the net 40 is the victim and is checked.
        let got = update_entries(
            &[mark(net(40), net(30))],
            Some(0),
            &ids,
            &live,
            &tries,
            Some(0),
        );
        assert_eq!(got, [en(1, true, 2, Some(0)), en(0, false, 0, Some(0))]);
        // The aggressor is a blockage: nothing else can move, so the net itself is routed, and
        // there is no check.
        let blocked = mark(net(40), Some(Owner::Blockage(1)));
        let got = update_entries(&[blocked], Some(0), &ids, &live, &tries, Some(0));
        assert_eq!(got, [en(0, true, 1, Some(0))]);
        // The markers of a clip start: the first owner is the victim, the second the aggressor,
        // and a net twice is made once (the routes first, by reroutes and net id, then the checks).
        let marks = [
            mark(net(40), net(10)),
            mark(net(30), net(10)),
            mark(net(20), net(30)),
        ];
        let got = update_entries(&marks, None, &ids, &live, &tries, None);
        assert_eq!(
            got,
            [
                en(1, true, 2, None),
                en(3, true, 4, None),
                en(2, false, 0, None),
                en(1, false, 0, None),
                en(0, false, 0, None),
            ]
        );
        // A net that cannot move is no aggressor: the victim is routed instead, and the other net
        // is checked.
        let live = [true, false, true, true];
        let got = update_entries(&[mark(net(40), net(30))], None, &ids, &live, &tries, None);
        assert_eq!(got, [en(0, true, 1, None), en(1, false, 0, None)]);
    }

    #[test]
    fn a_batch_is_pushed_by_reroutes_then_net_then_the_net_that_made_it_and_once() {
        // Members 0..4 with the ids 40, 30, 20, 10.
        let ids = [40, 30, 20, 10];
        let got = batch(
            vec![
                e(0, 1, Some(3)),
                e(1, 0, Some(3)),
                e(2, 1, Some(0)),
                e(2, 1, Some(3)),
                e(3, 1, None),
                e(0, 1, Some(3)),
            ],
            &ids,
        );
        assert_eq!(
            got,
            [
                e(1, 0, Some(3)),
                e(3, 1, None),
                e(2, 1, Some(3)),
                e(2, 1, Some(0)),
                e(0, 1, Some(3)),
            ]
        );
    }

    #[test]
    fn an_entry_is_skipped_in_a_drc_row_only_when_the_net_and_its_checker_are_clean_now() {
        let seen = [Some((7, 0)), Some((7, 0)), Some((7, 2)), Some((6, 0)), None];
        let from_one = e(0, 0, Some(1));
        assert!(skip_clean(RipUp::Drc, &from_one, &seen, 7));
        // Not in the other modes.
        assert!(!skip_clean(RipUp::NearDrc, &from_one, &seen, 7));
        assert!(!skip_clean(RipUp::All, &from_one, &seen, 7));
        // Not with a violation left at either check, a check before the last route or none.
        assert!(!skip_clean(RipUp::Drc, &e(0, 0, Some(2)), &seen, 7));
        assert!(!skip_clean(RipUp::Drc, &e(2, 0, Some(1)), &seen, 7));
        assert!(!skip_clean(RipUp::Drc, &e(3, 0, Some(1)), &seen, 7));
        assert!(!skip_clean(RipUp::Drc, &e(4, 0, Some(1)), &seen, 7));
        assert!(!skip_clean(RipUp::Drc, &e(0, 0, Some(3)), &seen, 7));
        // An entry with no net that made it is never skipped.
        assert!(!skip_clean(RipUp::Drc, &e(0, 0, None), &seen, 7));
        // And not after another route.
        assert!(!skip_clean(RipUp::Drc, &from_one, &seen, 8));
    }

    #[test]
    fn the_nets_that_start_empty_go_by_pins_then_the_area_of_their_pins_then_id() {
        let ids = [5, 4, 3, 2, 1];
        let pins = [
            (3, Some(box_of(10, 10))),
            (2, Some(box_of(100, 100))),
            (2, Some(box_of(10, 10))),
            (2, Some(box_of(10, 10))),
            (3, None),
        ];
        let order = empty_order(&[0, 1, 2, 3, 4], &[], &pins, &ids);
        // Two pins first: the small box first, the equal boxes by id (3 before 4); then 100 by
        // 100; then three pins: the net with no box has area 0, so it is first.
        assert_eq!(order, [3, 2, 1, 4, 0]);
        // The nets of the markers come first, in the order of the markers.
        assert_eq!(
            empty_order(&[0, 1, 2, 3, 4], &[1, 0], &pins, &ids),
            [1, 0, 3, 2, 4]
        );
    }
}

#[cfg(test)]
mod queue_tests {
    //! The queue of a clip on a hand-made world: layers `m1` (horizontal) and `m2` (vertical), a
    //! window of two `GCell`s 1200 DBU high, the tracks every 200 from 100.
    use std::sync::Arc;

    use craft_core::geom::{Point, Rect};
    use craft_db::library::{Direction, Layer, LayerKind, LayerRules};
    use sc_drc::{Class, Engine, Owner, Rule, Scope, Shape, Tech, Violation};

    use super::super::graph::{Kit, LayerInfo, LayerUse, PairVia, WindowGraph};
    use super::super::strategy::{self, RipUp, Row};
    use super::super::window::{FIXED_ONE, Prices, Router, Search, Term, mark_engine};
    use super::super::{DetailedInput, DetailedNet, RoutedVia, RoutedWire, Terminal};
    use super::{Member, RWin, Routed, Window, grown, ripped_of, run_queue, shapes_of};
    use crate::access::{AccessVia, Piece};

    type Metal = (Vec<RoutedWire>, Vec<RoutedVia>);

    /// A row of the table with the mode `mode`: eight reroutes per net and the decay of the
    /// third row, and a marker that costs more than the short step price of the harness (the
    /// harness sets its own conflict prices).
    fn row_of(mode: RipUp) -> Row {
        Row {
            mode,
            marker_cost: 128,
            ..strategy::TABLE[3]
        }
    }

    fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: at(x0, y0),
            hi: at(x1, y1),
        }
    }

    fn tech() -> Tech {
        let l = |name: &str, kind, direction| Layer {
            masks: None,
            name: name.to_owned(),
            kind,
            direction,
            pitch: at(200, 200),
            offset: at(0, 0),
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let layers = [
            l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
            l("v1", LayerKind::Cut, None),
            l("m2", LayerKind::Routing, Some(Direction::Vertical)),
        ];
        let mut rules = vec![LayerRules::default(); 3];
        rules[0]
            .min_enclosed_area
            .push(craft_db::library::MinEnclosedArea {
                area_um2: 0.04,
                width: None,
            });
        Tech::new(&layers, &rules, 1000, 1).0
    }

    fn input(nets: Vec<DetailedNet>) -> DetailedInput {
        let p = |layer, r| Piece { layer, rect: r };
        DetailedInput {
            held: crate::detailed::held::Held::default(),
            pin_layers: Vec::new(),
            vias: vec![AccessVia {
                name: "v12".to_owned(),
                default: true,
                generated: false,
                bottom: 0,
                cut: 1,
                top: 2,
                pieces: vec![
                    p(0, rect(-50, -50, 50, 50)),
                    p(1, rect(-30, -30, 30, 30)),
                    p(2, rect(-50, -50, 50, 50)),
                ],
            }],
            nets,
            ..DetailedInput::default()
        }
    }

    fn net(id: u32, terminals: Vec<Terminal>) -> DetailedNet {
        DetailedNet {
            id,
            terminals,
            ..DetailedNet::default()
        }
    }

    fn t(x: i32, y: i32, layer: u8) -> Terminal {
        Terminal {
            at: at(x, y),
            layer,
            via: None,
        }
    }

    fn h(layer: u8, x0: i32, x1: i32, y: i32) -> RoutedWire {
        RoutedWire {
            layer,
            a: at(x0, y),
            b: at(x1, y),
        }
    }

    fn v(layer: u8, x: i32, y0: i32, y1: i32) -> RoutedWire {
        RoutedWire {
            layer,
            a: at(x, y0),
            b: at(x, y1),
        }
    }

    fn via_at(x: i32, y: i32) -> RoutedVia {
        RoutedVia {
            via: 0,
            at: at(x, y),
        }
    }

    /// A member of the queue: its terminals, its metal.
    #[derive(Clone)]
    struct Spec {
        net: u32,
        terms: Vec<Terminal>,
        wires: Vec<RoutedWire>,
        vias: Vec<RoutedVia>,
        /// No search node for the first terminal: the search fails.
        blind: bool,
    }

    /// What a clip gave: the window result, the metal of each net after it and the violation
    /// counts before and after, by a check of the whole world.
    struct Clip {
        out: Window,
        after: Vec<Metal>,
        before: usize,
        now: usize,
        /// The nodes the searches of the clip took from their queues.
        pops: u64,
    }

    thread_local! {
        /// The job the next clip of this thread watches for a cancel.
        static WATCH: std::cell::RefCell<Option<craft_kernel::Job>> = const { std::cell::RefCell::new(None) };
    }

    /// Runs the queue of a clip over `specs` with the fixed shapes `fixed`, counting over `area`.
    fn clip(specs: &[Spec], fixed: &[Shape], row: &Row, area: Rect) -> Clip {
        clip_in(
            specs,
            fixed,
            row,
            area,
            rect(0, 0, 4000, 1200),
            &[],
            (1024, 1),
        )
    }

    /// The same, where `empties` says per net whether it starts empty (a net past its end does).
    fn clip_empty(
        specs: &[Spec],
        fixed: &[Shape],
        row: &Row,
        area: Rect,
        empties: &[bool],
    ) -> Clip {
        clip_in(
            specs,
            fixed,
            row,
            area,
            rect(0, 0, 4000, 1200),
            empties,
            (1024, 1),
        )
    }

    /// The same with the short step price and the factor of a shape that cannot move.
    fn clip_priced(
        specs: &[Spec],
        fixed: &[Shape],
        row: &Row,
        empties: &[bool],
        price: (u64, u64),
    ) -> Clip {
        let area = rect(0, 0, 4000, 1200);
        clip_in(specs, fixed, row, area, area, empties, price)
    }

    /// The same with the clip's own rectangle `win_rect`.
    fn clip_in(
        specs: &[Spec],
        fixed: &[Shape],
        row: &Row,
        area: Rect,
        win_rect: Rect,
        empties: &[bool],
        price: (u64, u64),
    ) -> Clip {
        clip_with(tech(), specs, fixed, row, area, win_rect, empties, price)
    }

    /// The same over the technology `tech`.
    #[allow(clippy::too_many_arguments, reason = "the inputs of a test clip")]
    fn clip_with(
        tech: Tech,
        specs: &[Spec],
        fixed: &[Shape],
        row: &Row,
        area: Rect,
        win_rect: Rect,
        empties: &[bool],
        price: (u64, u64),
    ) -> Clip {
        row0(
            tech, specs, fixed, row, area, win_rect, empties, price, false,
        )
    }

    /// The same, as the first iteration (`first`) or not.
    #[allow(clippy::too_many_arguments, reason = "the inputs of a test clip")]
    fn row0(
        tech: Tech,
        specs: &[Spec],
        fixed: &[Shape],
        row: &Row,
        area: Rect,
        win_rect: Rect,
        empties: &[bool],
        (short, fixed_factor): (u64, u64),
        first: bool,
    ) -> Clip {
        let tech = Arc::new(tech);
        let xs = [0, 2000, 4000];
        let ys = [0, 1200];
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            layer_pitch: 200,
            wrong_way: false,
        };
        let kit = Kit {
            layers: vec![layer(0, true), layer(2, false)],
            pairs: vec![PairVia {
                via: 0,
                cut_lib: 1,
                bottom: rect(-50, -50, 50, 50),
                cut: rect(-30, -30, 30, 30),
                top: rect(-50, -50, 50, 50),
            }],
            xs: &xs,
            ys: &ys,
            pitch: 200,
            tech: &tech,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        let nets: Vec<DetailedNet> = specs.iter().map(|s| net(s.net, s.terms.clone())).collect();
        let inp = input(nets);
        let win = RWin {
            lo: (0, 0),
            hi: (1, 0),
            rect: win_rect,
            colour: 0,
            viols: Vec::new(),
        };
        let size = (2, 1);
        let uses: Vec<LayerUse> = [true, false]
            .iter()
            .map(|_| LayerUse {
                forced: Vec::new(),
                coords: Vec::new(),
            })
            .collect();
        let mut graph = WindowGraph::build(&kit, win.rect, win.lo, size, &uses);
        let mut terms: Vec<Vec<Term>> = Vec::new();
        for s in specs {
            let mut list = Vec::new();
            for (j, tm) in s.terms.iter().enumerate() {
                let node = graph.terminal(&kit, usize::from(tm.layer), tm.at, s.net);
                list.push(Term {
                    nodes: if s.blind && j == 0 {
                        Vec::new()
                    } else {
                        node.into_iter().collect()
                    },
                    price: vec![0],
                    ..Term::default()
                });
            }
            terms.push(list);
        }
        for s in specs {
            for tm in &s.terms {
                graph.own_point(&kit, usize::from(tm.layer), tm.at, s.net);
            }
        }
        graph.finish(&kit);
        let (engine, _) = Engine::build(Arc::clone(&tech), fixed.to_vec(), Scope::Routed).unwrap();
        let mut movable: Vec<u32> = specs.iter().map(|s| s.net).collect();
        movable.sort_unstable();
        mark_engine(
            &mut graph,
            &kit,
            &engine,
            grown(win.rect, kit.tech.max_halo()),
            Some(&movable[..]),
            &crate::detailed::held::Held::default(),
        );
        let mut search = Search::new(graph.n_nodes as usize, 2, size);
        WATCH.with_borrow(|j| {
            if let Some(j) = j {
                search.watch(j);
            }
        });
        let base = graph.marks.clone();
        let mut router = Router {
            kit: &kit,
            input: &inp,
            graph,
            prices: Prices {
                via: 64,
                short,
                fixed: fixed_factor * FIXED_ONE,
                // A cheap short makes every conflict cheap.
                space: 256.min(short),
                outside: 1,
                across: 0,
                off_track: 1,
                off_guide_via: 64,
                access: 0,
                // The flat prices of the first pass, a marker at the price of its multiple of a
                // pitch: the worlds of these tests are small and their conflicts are not priced by
                // length.
                per_length: false,
                drc: 0,
                marker: u64::from(row.marker_cost) * 16,
                fixed_mult: 0,
            },
            rect: win.rect,
        };
        let cells: Vec<(u8, u16, u16)> = (0..2u8)
            .flat_map(|l| (0..2u16).map(move |c| (l, c, 0u16)))
            .collect();
        let members: Vec<Member<'_>> = specs
            .iter()
            .zip(terms)
            .enumerate()
            .map(|(k, (s, terms))| Member {
                net: k as u32,
                cells: &cells,
                terms,
                points: s.terms.iter().map(|x| (x.layer, x.at, None)).collect(),
                wires: s.wires.clone(),
                vias: s.vias.clone(),
                access: Vec::new(),
                empty: match row.mode {
                    RipUp::Drc => false,
                    RipUp::All => true,
                    RipUp::NearDrc => empties.get(k).copied().unwrap_or(true),
                },
            })
            .collect();
        let live = vec![true; members.len()];
        let ctx = (Arc::clone(&tech), Scope::Routed, fixed.to_vec());
        let count = |routes: &[Metal]| -> usize {
            let mut sh = fixed.to_vec();
            for (k, r) in routes.iter().enumerate() {
                sh.extend(shapes_of(&kit, &inp, inp.nets[k].id, &r.0, &r.1));
            }
            let (e, _) = Engine::build(Arc::clone(&tech), sh, Scope::Routed).unwrap();
            e.check_region(rect(-1000, -1000, 6000, 3000)).len()
        };
        let start: Vec<Metal> = specs
            .iter()
            .map(|s| (s.wires.clone(), s.vias.clone()))
            .collect();
        let before = count(&start);
        let out = run_queue(
            &kit,
            &inp,
            &win,
            &mut router,
            &mut search,
            &members,
            &live,
            ctx,
            &base,
            first,
            true,
            first,
            row.maze_end_iter,
            row,
            area,
        );
        let pops = search.ctr.pops;
        let after: Vec<Metal> = out
            .0
            .iter()
            .zip(&start)
            .map(|(o, s): (&Routed, &Metal)| {
                o.as_ref()
                    .map_or_else(|| s.clone(), |r| (r.0.clone(), r.1.clone()))
            })
            .collect();
        let now = count(&after);
        Clip {
            out,
            after,
            before,
            now,
            pops,
        }
    }

    /// [`tech`] with a spacing of `min` between the cuts of `v1`. The cuts of the kit are 60 wide
    /// on tracks of 200, so two vias one track apart have a gap of 140 and two tracks apart 340.
    fn tech_cut(min: i32) -> Tech {
        let l = |name: &str, kind, direction| Layer {
            masks: None,
            name: name.to_owned(),
            kind,
            direction,
            pitch: at(200, 200),
            offset: at(0, 0),
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let layers = [
            l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
            l("v1", LayerKind::Cut, None),
            l("m2", LayerKind::Routing, Some(Direction::Vertical)),
        ];
        let mut rules = vec![LayerRules::default(); 3];
        rules[1].spacing.push(craft_db::library::Spacing {
            min,
            rule: craft_db::library::SpacingRule::Cut {
                center_to_center: false,
                same_net: false,
                kind: craft_db::library::CutSpacing::Plain,
            },
        });
        Tech::new(&layers, &rules, 1000, 1).0
    }

    /// The metal of `specs` after each was routed once from nothing, as in the first iteration,
    /// and the violations left.
    /// One try per net, so no marker of an earlier try helps the search.
    fn routed_once(min: i32, specs: &[Spec], fixed: &[Shape]) -> (Vec<Metal>, usize) {
        let row = Row {
            maze_end_iter: 1,
            ..row_of(RipUp::All)
        };
        let area = rect(0, 0, 4000, 1200);
        let c = row0(
            tech_cut(min),
            specs,
            fixed,
            &row,
            area,
            area,
            &[],
            (1024, 1),
            true,
        );
        (c.after, c.now)
    }

    fn unrouted(net: u32, terms: Vec<Terminal>) -> Spec {
        Spec {
            net,
            terms,
            wires: Vec::new(),
            vias: Vec::new(),
            blind: false,
        }
    }

    /// The least distance along y of two vias of `vias` on one column.
    fn least_hop(vias: &[RoutedVia]) -> Option<i32> {
        let mut out = None;
        for (k, a) in vias.iter().enumerate() {
            for b in &vias[k + 1..] {
                if a.at.x == b.at.x {
                    let d = (a.at.y - b.at.y).abs();
                    out = Some(out.map_or(d, |o: i32| o.min(d)));
                }
            }
        }
        out
    }

    /// A blockage of one track crossing on the library layer `layer`.
    fn spot(layer: u16, x: i32, y: i32) -> Shape {
        Shape {
            layer,
            owner: Owner::Blockage(1),
            rect: rect(x - 50, y - 50, x + 50, y + 50),
            class: Class::Fixed,
            mask: None,
        }
    }

    // The search keeps the least-cost way to a node, and the price of a clash falls on the second
    // via of a hop. So the walls below leave a way round whose nodes no shorter hop reaches first.

    #[test]
    fn a_path_goes_round_a_wall_by_a_hop_as_long_as_the_cuts_of_one_net_ask() {
        let a = [unrouted(1, vec![t(500, 500, 0), t(3500, 500, 0)])];
        let walls = [spot(0, 1900, 500)];
        let (after, left) = routed_once(140, &a, &walls);
        assert_eq!(least_hop(&after[0].1), Some(200), "a gap of 140 is legal");
        assert_eq!(left, 0);
        let (after, left) = routed_once(141, &a, &walls);
        assert_eq!(least_hop(&after[0].1), Some(400), "{:?}", after[0].1);
        assert_eq!(left, 0);
    }

    #[test]
    fn a_branch_keeps_the_cut_spacing_to_a_via_the_tree_has() {
        // The first path has a via at (500, 500) and runs up on m2 to 1100. The branch to the
        // track 700 leaves m2 one track above that via, or at 1100 and comes back down.
        let a = [unrouted(
            1,
            vec![t(500, 500, 0), t(500, 1100, 1), t(2500, 700, 0)],
        )];
        let walls = [spot(0, 700, 500), spot(0, 700, 900)];
        let (after, left) = routed_once(140, &a, &walls);
        assert_eq!(least_hop(&after[0].1), Some(200), "a gap of 140 is legal");
        assert_eq!(left, 0);
        let (after, left) = routed_once(141, &a, &walls);
        assert_eq!(least_hop(&after[0].1), Some(400), "{:?}", after[0].1);
        assert_eq!(left, 0);
    }

    #[test]
    fn a_part_of_a_net_keeps_the_cut_spacing_to_the_vias_of_its_other_parts() {
        // Two parts of net 1, each with a via on the column 500, one track apart when both go
        // straight.
        let parts = [
            unrouted(1, vec![t(500, 500, 0), t(500, 100, 1)]),
            unrouted(1, vec![t(500, 700, 0), t(500, 1100, 1)]),
        ];
        let walls = [
            spot(2, 700, 900),
            spot(2, 300, 900),
            spot(2, 700, 300),
            spot(2, 300, 300),
        ];
        let least = |after: &[Metal]| {
            let all: Vec<RoutedVia> = after.iter().flat_map(|m| m.1.clone()).collect();
            least_hop(&all)
        };
        let (after, left) = routed_once(140, &parts, &walls);
        assert_eq!(least(&after), Some(200), "a gap of 140 is legal");
        assert_eq!(left, 0);
        let (after, left) = routed_once(141, &parts, &walls);
        assert!(least(&after) >= Some(400), "{after:?}");
        assert_eq!(left, 0);
    }

    /// The victim `A` runs straight through the fixed `Z` (a short it owns), the only clean ways
    /// round are the rows 100 and 1100, and the old metal of the blocker `B` (a loop between its
    /// two pins) holds both rows and owns no violation.
    fn boxed() -> (Vec<Spec>, Vec<Shape>) {
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let b = Spec {
            net: 2,
            terms: vec![t(1500, 500, 1), t(2500, 500, 1)],
            wires: vec![
                v(1, 1500, 100, 1100),
                v(1, 2500, 100, 1100),
                h(0, 1500, 2500, 100),
                h(0, 1500, 2500, 1100),
            ],
            vias: vec![
                via_at(1500, 100),
                via_at(2500, 100),
                via_at(1500, 1100),
                via_at(2500, 1100),
            ],
            blind: false,
        };
        let z = Shape {
            layer: 0,
            owner: Owner::Blockage(0),
            rect: rect(1900, 300, 2100, 900),
            class: Class::Fixed,
            mask: None,
        };
        (vec![a, b], vec![z])
    }

    /// A technology whose `m1` has a convex corner spacing of 100 and no other rule.
    fn tech_corner() -> Tech {
        let l = |name: &str, kind, direction| Layer {
            masks: None,
            name: name.to_owned(),
            kind,
            direction,
            pitch: at(200, 200),
            offset: at(0, 0),
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let layers = [
            l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
            l("v1", LayerKind::Cut, None),
            l("m2", LayerKind::Routing, Some(Direction::Vertical)),
        ];
        let mut rules = vec![LayerRules::default(); 3];
        rules[0]
            .corner_spacing
            .push(craft_db::library::CornerSpacing {
                corner: craft_db::library::CornerKind::Convex {
                    same_mask: false,
                    only: None,
                    except_eol: None,
                },
                except_same: None,
                rows: vec![craft_db::library::CornerSpacingRow {
                    width: 0,
                    spacing: 100,
                    spacing2: None,
                }],
            });
        Tech::new(&layers, &rules, 1000, 1).0
    }

    #[test]
    fn a_wire_end_one_corner_from_a_shape_gets_a_patch_past_it_and_the_check_is_clean() {
        // The wire of `A` ends at 3550; the fixed shape of another net starts at 3600, one track
        // above: a gap of 50 by 50 with no parallel run, under the corner spacing of 100.
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let z = Shape {
            layer: 0,
            owner: Owner::Net(7),
            rect: rect(3600, 600, 3800, 700),
            class: Class::Fixed,
            mask: None,
        };
        let area = rect(0, 0, 4000, 1200);
        let phase = row_of(RipUp::NearDrc);
        let c = clip_with(
            tech_corner(),
            &[a],
            &[z],
            &phase,
            area,
            area,
            &[],
            (1024, 1),
        );
        assert_eq!(c.before, 1, "the corner violation is there to start with");
        let wires = &c.after[0].0;
        assert_eq!(c.now, 0, "{wires:?}");
        // The wire reaches one unit past the start of the other shape: 3601 with the half width.
        let end = wires.iter().map(|w| w.a.x.max(w.b.x)).max().unwrap();
        assert_eq!(end, 3601 - 50, "{wires:?}");
    }

    #[test]
    fn a_route_that_does_not_change_still_gets_the_patch_of_its_corner_marker() {
        // The wire of `A` ends at 3550; the fixed shape of another net starts at 3600, one track
        // above: a gap of 50 by 50 with no parallel run, under the corner spacing of 100.
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let z = Shape {
            layer: 0,
            owner: Owner::Net(7),
            rect: rect(3600, 600, 3800, 700),
            class: Class::Fixed,
            mask: None,
        };
        let area = rect(0, 0, 4000, 1200);
        let phase = row_of(RipUp::Drc);
        let c = clip_with(
            tech_corner(),
            &[a],
            &[z],
            &phase,
            area,
            area,
            &[],
            (1024, 1),
        );
        assert_eq!(c.before, 1, "the corner violation is there to start with");
        let wires = &c.after[0].0;
        assert_eq!(c.now, 0, "{wires:?}");
        // The wire reaches one unit past the start of the other shape: 3601 with the half width.
        let end = wires.iter().map(|w| w.a.x.max(w.b.x)).max().unwrap();
        assert_eq!(end, 3601 - 50, "{wires:?}");
    }

    #[test]
    fn a_violation_beside_the_clip_whose_shape_meets_the_clip_starts_the_queue() {
        // The wire of `A` runs across the clip and ends at 3550, past it; the fixed shape of
        // another net starts at 3600, one track above: a corner violation under the spacing of
        // 100, in the part of the wire outside the clip. The marker is outside the route box, a
        // shape of its owner meets it.
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let z = Shape {
            layer: 0,
            owner: Owner::Net(7),
            rect: rect(3600, 600, 3800, 700),
            class: Class::Fixed,
            mask: None,
        };
        let area = rect(0, 0, 4000, 1200);
        let phase = row_of(RipUp::Drc);
        let near = rect(0, 0, 2000, 1200);
        let run = |a: Spec| {
            clip_with(
                tech_corner(),
                &[a],
                &[z],
                &phase,
                area,
                near,
                &[],
                (1024, 1),
            )
        };
        let c = run(a.clone());
        assert_eq!(c.before, 1, "the corner violation is there to start with");
        assert_eq!(
            c.out.4, 1,
            "the wire that meets the clip is not routed again"
        );
        // A shape of its owner that does not meet the clip starts nothing.
        let far = run(Spec {
            wires: vec![h(0, 2500, 3500, 500)],
            ..a
        });
        assert_eq!(far.before, 1);
        assert_eq!(far.out.4, 0);
    }

    #[test]
    fn a_patch_goes_past_the_other_shape_on_either_side_and_for_a_shape_of_the_same_net() {
        let tech = tech_corner();
        let xs = [0, 2000];
        let kit = Kit {
            layers: vec![LayerInfo {
                lib: 0,
                horizontal: true,
                width: 100,
                tracks: vec![100],
                layer_pitch: 200,
                wrong_way: false,
            }],
            pairs: Vec::new(),
            xs: &xs,
            ys: &xs,
            pitch: 200,
            tech: &tech,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        let shape = |net, x0, y0, x1, y1| Shape {
            layer: 0,
            owner: Owner::Net(net),
            rect: rect(x0, y0, x1, y1),
            class: Class::Routed,
            mask: None,
        };
        let marker = |r: Rect, a, b| Violation {
            layer: 0,
            rect: r,
            rule: Rule::CornerSpacing,
            owners: [Some(Owner::Net(a)), Some(Owner::Net(b))],
            measure: None,
        };
        // Own shape above the marker on the right: the patch runs left past the other shape.
        let own = shape(1, 1000, 500, 1400, 600);
        let other = shape(2, 700, 600, 950, 700);
        let m = marker(rect(950, 600, 1000, 600), 1, 2);
        // A marker with no extent across gets none.
        assert_eq!(super::corner_patches(&kit, &[m], 1, &[own, other], &[]), []);
        let m = marker(rect(950, 550, 1000, 600), 1, 2);
        let own = shape(1, 1000, 500, 1400, 550);
        let w = super::corner_patches(&kit, &[m], 1, &[own, other], &[]);
        assert_eq!(
            w,
            [RoutedWire {
                layer: 0,
                a: at(1200, 525),
                b: at(950 - 1 + 50, 525)
            }]
        );
        // The same net on both sides: one patch only.
        let a = shape(1, 0, 500, 950, 550);
        let m = marker(rect(950, 550, 1000, 600), 1, 1);
        let b = shape(1, 1000, 600, 1400, 650);
        assert_eq!(super::corner_patches(&kit, &[m], 1, &[a, b], &[]).len(), 1);
        // A marker of two other nets gets none.
        assert_eq!(super::corner_patches(&kit, &[m], 3, &[a, b], &[]), []);
    }

    #[test]
    fn a_blocker_that_owns_no_violation_moves_when_the_clip_starts_empty_and_not_otherwise() {
        let (specs, fixed) = boxed();
        let area = rect(0, 0, 4000, 1200);
        let empty = row_of(RipUp::NearDrc);
        let c = clip(&specs, &fixed, &empty, area);
        assert_eq!(c.before, 1);
        assert!(!c.out.2, "the clip was refused");
        assert!(c.now <= c.before, "an empty clip ended worse");
        assert!(c.out.0[0].is_some(), "the victim did not move");
        assert!(c.out.0[1].is_some(), "the blocker did not move");
        // A net is routed at most as often as the row allows.
        assert!(c.out.4 <= 8, "{}", c.out.4);
        // Among the old metal of the blocker only the owners start: the clip ends no worse,
        // so it is written back.
        let among = row_of(RipUp::Drc);
        let c = clip(&specs, &fixed, &among, area);
        assert!(!c.out.2, "a clip that is no worse was refused");
        assert!(c.now <= c.before);
    }

    #[test]
    fn a_blocker_with_its_metal_is_routed_when_the_victims_new_route_shorts_it_and_the_clip_ends_clean()
     {
        let (specs, fixed) = boxed();
        let area = rect(0, 0, 4000, 1200);
        let phase = row_of(RipUp::NearDrc);
        // Only the victim starts empty; the blocker owns no violation and keeps its metal.
        let c = clip_empty(&specs, &fixed, &phase, area, &[true, false]);
        assert_eq!(c.before, 1);
        assert!(!c.out.2, "the clip was refused");
        assert_eq!(c.now, 0, "the clip ends clean");
        assert!(c.out.0[0].is_some(), "the victim did not move");
        assert!(c.out.0[1].is_some(), "the blocker was not routed");
        // The victim is searched first, its new route shorts the blocker, which is named and
        // searched once; the victim's own count of tries stays one.
        assert!(c.out.4 <= 8, "a net was routed {} times", c.out.4);
    }

    #[test]
    fn the_owner_of_a_violation_that_keeps_its_metal_starts_the_queue_of_a_drc_row() {
        let (mut specs, mut fixed) = boxed();
        // Net 3 runs through a fixed shape: a violation it owns, though no window plan lists it.
        specs.push(Spec {
            net: 3,
            terms: vec![t(3100, 1100, 0), t(3900, 1100, 0)],
            wires: vec![h(0, 3100, 3900, 1100)],
            vias: Vec::new(),
            blind: false,
        });
        fixed.push(Shape {
            layer: 0,
            owner: Owner::Blockage(1),
            rect: rect(3450, 1000, 3550, 1200),
            class: Class::Fixed,
            mask: None,
        });
        let phase = row_of(RipUp::Drc);
        let area = rect(0, 0, 4000, 1200);
        let c = clip(&specs, &fixed, &phase, area);
        assert_eq!(c.before, 2);
        assert!(c.out.0[2].is_some(), "the owner was never searched");
        assert!(
            c.now < c.before,
            "the owner of the violation was not searched"
        );
    }

    #[test]
    fn a_named_member_whose_search_fails_keeps_its_metal() {
        let (mut specs, fixed) = boxed();
        specs[1].blind = true;
        let phase = row_of(RipUp::NearDrc);
        let c = clip_empty(
            &specs,
            &fixed,
            &phase,
            rect(0, 0, 4000, 1200),
            &[true, false],
        );
        assert!(c.out.0[1].is_none(), "the blocker changed");
        assert_eq!(c.after[1], (specs[1].wires.clone(), specs[1].vias.clone()));
        assert!(c.out.3 >= 1, "its failed search is counted");
    }

    #[test]
    fn a_net_nothing_names_keeps_its_metal_and_is_never_searched() {
        let (mut specs, fixed) = boxed();
        // A net far from the marker and from the routes of the others.
        specs.push(Spec {
            net: 3,
            terms: vec![t(3700, 1100, 0), t(3900, 1100, 0)],
            wires: vec![h(0, 3700, 3900, 1100)],
            vias: Vec::new(),
            blind: false,
        });
        let area = rect(0, 0, 4000, 1200);
        let phase = row_of(RipUp::NearDrc);
        let c = clip_empty(&specs, &fixed, &phase, area, &[true, false, false]);
        assert_eq!(c.now, 0);
        assert!(c.out.0[0].is_some() && c.out.0[1].is_some());
        assert!(c.out.0[2].is_none(), "the far net kept its metal");
        assert_eq!(c.after[2], (specs[2].wires.clone(), specs[2].vias.clone()));
        assert!(c.out.4 <= 8, "a net was routed {} times", c.out.4);
    }

    #[test]
    fn a_net_with_a_hole_whose_polygon_is_anchored_outside_the_clip_is_counted_and_rerouted() {
        // A loop of the net's own wire encloses a hole of 100 by 100 (under the minimum enclosed
        // area); the polygon is anchored at its lower left corner, outside the counted area.
        let spec = Spec {
            net: 1,
            terms: vec![t(900, 500, 0), t(1100, 700, 0)],
            wires: vec![
                h(0, 900, 1100, 500),
                h(0, 900, 1100, 700),
                v(0, 900, 500, 700),
                v(0, 1100, 500, 700),
            ],
            vias: Vec::new(),
            blind: false,
        };
        let phase = row_of(RipUp::NearDrc);
        let area = rect(900, 500, 4000, 1200);
        let c = clip_empty(&[spec], &[], &phase, area, &[true]);
        assert_eq!(c.before, 1, "the hole is counted where it lies");
        assert_eq!(c.now, 0, "the reroute clears it");
        assert!(c.out.0[0].is_some(), "the net was routed again");
    }

    /// Whether any wire of net `n` of `c` after the clip meets `r`.
    fn meets(c: &Clip, n: usize, r: Rect) -> bool {
        c.after[n].0.iter().any(|w| {
            let l = Rect {
                lo: Point {
                    x: w.a.x.min(w.b.x) - 50,
                    y: w.a.y.min(w.b.y) - 50,
                },
                hi: Point {
                    x: w.a.x.max(w.b.x) + 50,
                    y: w.a.y.max(w.b.y) + 50,
                },
            };
            w.layer == 0 && l.lo.x < r.hi.x && r.lo.x < l.hi.x && l.lo.y < r.hi.y && r.lo.y < l.hi.y
        })
    }

    #[test]
    fn a_victim_does_not_cross_a_fixed_wall_or_a_net_outside_the_clip_when_a_member_can_move() {
        let phase = row_of(RipUp::NearDrc);
        let wall = rect(1950, 300, 2050, 900);
        // A wall of a net outside the clip is held at the routed price, which the search may
        // pay: only a shape that is no net keeps the victim out for good.
        let owner = Owner::Blockage(0);
        let (specs, mut fixed) = boxed();
        fixed[0].owner = owner;
        fixed[0].rect = wall;
        let c = clip_priced(&specs, &fixed, &phase, &[true, false], (256, 10));
        assert_eq!(c.now, 0, "{owner:?}");
        assert!(!meets(&c, 0, wall), "the victim crossed {owner:?}");
    }

    #[test]
    fn the_reset_of_a_changed_net_takes_off_all_its_metal_but_the_access_vias_and_the_held_metal() {
        use crate::detailed::RoutedNet;
        use crate::detailed::held::HeldNet;
        use crate::detailed::repair::{NetGeom, reset_plan};
        let w = |layer, x0, x1| RoutedWire {
            layer,
            a: Point { x: x0, y: 500 },
            b: Point { x: x1, y: 500 },
        };
        let v = |at| RoutedVia {
            via: 0,
            at: Point { x: at, y: 500 },
        };
        let g = NetGeom {
            wires: vec![
                (w(0, 0, 400), 10),
                (w(1, 400, 800), 11),
                (w(1, 500, 600), 12),
            ],
            vias: vec![(v(400), 20), (v(800), 21), (v(0), 22)],
        };
        let held = HeldNet {
            net: 1,
            route: RoutedNet {
                wires: vec![w(1, 400, 800)],
                vias: vec![v(800)],
            },
            shapes: Vec::new(),
        };
        let access = |x: &RoutedVia| x.at.x == 0;
        let mut p = reset_plan(1, &g, None, access);
        p.remove_wires.sort_unstable();
        assert_eq!(
            (p.remove_wires, p.remove_vias),
            (vec![10, 11, 12], vec![20, 21])
        );
        // The held wire and the pieces inside it, and the held via, stay.
        let p = reset_plan(1, &g, Some(&held), access);
        assert_eq!((p.remove_wires, p.remove_vias), (vec![10], vec![20]));
    }

    #[test]
    fn held_metal_is_a_fixed_shape_of_its_net_for_the_others_and_for_itself() {
        use super::super::graph::{FIXED, HELD};
        use crate::detailed::held::{Held, HeldNet};
        let tech = Arc::new(tech());
        let xs = [0, 2000, 4000];
        let ys = [0, 1200];
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            layer_pitch: 200,
            wrong_way: false,
        };
        let kit = Kit {
            layers: vec![layer(0, true), layer(2, false)],
            pairs: vec![PairVia {
                via: 0,
                cut_lib: 1,
                bottom: rect(-50, -50, 50, 50),
                cut: rect(-30, -30, 30, 30),
                top: rect(-50, -50, 50, 50),
            }],
            xs: &xs,
            ys: &ys,
            pitch: 200,
            tech: &tech,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        let metal = rect(300, 500, 700, 600);
        let shapes = vec![
            Shape {
                layer: 0,
                owner: Owner::Net(1),
                rect: metal,
                class: Class::Routed,
                mask: None,
            },
            Shape {
                layer: 0,
                owner: Owner::Net(2),
                rect: rect(2300, 500, 2700, 600),
                class: Class::Routed,
                mask: None,
            },
        ];
        let held = Held::new(vec![HeldNet {
            net: 1,
            route: crate::detailed::RoutedNet::default(),
            shapes: vec![(0, metal)],
        }]);
        let marks = |movable: &[u32], held: &Held| {
            let (e, _) = Engine::build(Arc::clone(&tech), shapes.clone(), Scope::All).unwrap();
            let uses: Vec<LayerUse> = [true, false]
                .iter()
                .map(|_| LayerUse {
                    forced: Vec::new(),
                    coords: Vec::new(),
                })
                .collect();
            let mut g = WindowGraph::build(&kit, rect(0, 0, 4000, 1200), (0, 0), (2, 1), &uses);
            mark_engine(
                &mut g,
                &kit,
                &e,
                rect(0, 0, 4000, 1200),
                Some(movable),
                held,
            );
            g.marks.wire_short.clone()
        };
        // Net 1 is no member of the clip: its metal is held at the routed price, unless the
        // hop of the antenna repair makes it a fixed shape.
        let plain = marks(&[2], &Held::default());
        assert!(plain.contains(&HELD) && !plain.contains(&FIXED));
        let fixed = marks(&[2], &held);
        assert!(
            fixed.contains(&FIXED) && !fixed.contains(&HELD),
            "{fixed:?}"
        );
        // A member net sees its own held metal as a fixed shape of its own: not as itself.
        let own = marks(&[1, 2], &held);
        assert!(!own.contains(&1) && own.contains(&2), "{own:?}");
        assert!(marks(&[1, 2], &Held::default()).contains(&1));
    }

    #[test]
    fn a_net_that_is_no_member_blocks_every_net_and_a_member_does_not() {
        use super::super::graph::{BLOCKED, FIXED, HELD, MANY, OBSTRUCT};
        let tech = Arc::new(tech());
        let xs = [0, 2000, 4000];
        let ys = [0, 1200];
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            layer_pitch: 200,
            wrong_way: false,
        };
        let kit = Kit {
            layers: vec![layer(0, true), layer(2, false)],
            pairs: vec![PairVia {
                via: 0,
                cut_lib: 1,
                bottom: rect(-50, -50, 50, 50),
                cut: rect(-30, -30, 30, 30),
                top: rect(-50, -50, 50, 50),
            }],
            xs: &xs,
            ys: &ys,
            pitch: 200,
            tech: &tech,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        let on = |net, r| Shape {
            layer: 0,
            owner: Owner::Net(net),
            rect: r,
            class: Class::Routed,
            mask: None,
        };
        let shapes = vec![
            on(1, rect(300, 500, 700, 600)),
            on(2, rect(2300, 500, 2700, 600)),
        ];
        let marks_of = |shapes: Vec<Shape>, movable: Option<&[u32]>| {
            let (e, _) = Engine::build(Arc::clone(&tech), shapes, Scope::All).unwrap();
            let uses: Vec<LayerUse> = [true, false]
                .iter()
                .map(|_| LayerUse {
                    forced: Vec::new(),
                    coords: Vec::new(),
                })
                .collect();
            let mut g = WindowGraph::build(&kit, rect(0, 0, 4000, 1200), (0, 0), (2, 1), &uses);
            mark_engine(
                &mut g,
                &kit,
                &e,
                rect(0, 0, 4000, 1200),
                movable,
                &crate::detailed::held::Held::default(),
            );
            g.marks.wire_short.clone()
        };
        let marks = |movable: Option<&[u32]>| marks_of(shapes.clone(), movable);
        let all = marks(None);
        assert!(all.contains(&1) && all.contains(&2) && !all.contains(&MANY));
        assert!(!all.contains(&FIXED));
        // Net 1 is a member of the clip, net 2 is not: it is held, at the routed price.
        let some = marks(Some(&[1]));
        assert!(some.contains(&1) && some.contains(&HELD) && !some.contains(&2));
        assert!(!some.contains(&MANY) && !some.contains(&FIXED));
        // A blockage is no net: it is OBSTRUCT whether or not a movable list is given.
        let block = Shape {
            layer: 0,
            owner: Owner::Blockage(0),
            rect: rect(3300, 500, 3700, 600),
            class: Class::Fixed,
            mask: None,
        };
        let mut with = shapes.clone();
        with.push(block);
        for movable in [None, Some(&[1u32][..])] {
            let m = marks_of(with.clone(), movable);
            assert!(m.contains(&OBSTRUCT), "{movable:?}");
            assert!(!m.contains(&MANY), "{movable:?}");
        }
        // A blockage on the metal of a net: the site is BLOCKED, not that net and not MANY.
        let over = vec![
            on(1, rect(300, 500, 700, 600)),
            Shape {
                layer: 0,
                owner: Owner::Blockage(0),
                rect: rect(300, 500, 700, 600),
                class: Class::Fixed,
                mask: None,
            },
        ];
        for movable in [None, Some(&[1u32][..])] {
            let m = marks_of(over.clone(), movable);
            assert!(m.contains(&BLOCKED), "{movable:?}");
            assert!(!m.contains(&1) && !m.contains(&MANY), "{movable:?}");
        }
    }

    /// A victim whose terminals lie on both sides of a block of another net on its layer.
    fn across_block(owner: Owner, class: Class) -> Clip {
        let a = Spec {
            net: 1,
            terms: vec![t(1100, 100, 0), t(1100, 1100, 0)],
            wires: vec![v(0, 1100, 100, 1100)],
            vias: Vec::new(),
            blind: false,
        };
        let z = Shape {
            layer: 0,
            owner,
            rect: rect(0, 500, 4000, 700),
            class,
            mask: None,
        };
        // A crossing costs a short at the price 0 and a fixed shape one factor of it.
        clip_priced(&[a], &[z], &row_of(RipUp::All), &[true], (0, 1))
    }

    #[test]
    fn a_marker_that_straddles_the_edge_of_the_clip_area_starts_the_clip_and_its_net_is_ripped() {
        // The wire of `A` runs across a blockage at x 1050 to 1150. The area of the clip starts at
        // x 1100: the short lies half in it and its first corner (1050, 500) outside.
        let a = Spec {
            net: 1,
            terms: vec![t(1100, 100, 0), t(1100, 1100, 0)],
            wires: vec![v(0, 1100, 100, 1100)],
            vias: Vec::new(),
            blind: false,
        };
        let wall = Shape {
            layer: 0,
            owner: Owner::Blockage(0),
            rect: rect(0, 500, 4000, 700),
            class: Class::Fixed,
            mask: None,
        };
        let c = clip_in(
            &[a],
            &[wall],
            &row_of(RipUp::Drc),
            rect(1100, 0, 4000, 1200),
            rect(0, 0, 4000, 1200),
            &[false],
            (1024, 1),
        );
        assert_eq!(c.before, 1, "the short is there to start with");
        assert!(c.out.0[0].is_some(), "the net was ripped and routed again");
        assert!(!crosses_block(&c), "{:?}", c.after[0]);
        assert_eq!(c.now, 0);
    }

    fn crosses_block(c: &Clip) -> bool {
        c.after[0]
            .0
            .iter()
            .any(|w| w.layer == 0 && w.a.y.min(w.b.y) <= 700 && w.a.y.max(w.b.y) >= 500)
    }

    #[test]
    fn a_net_never_crosses_the_supply_wiring_of_another_net_on_its_layer() {
        // Supply wiring of net 9: blocked, whatever the other prices say.
        let supply = across_block(Owner::Net(9), Class::Special);
        assert!(!crosses_block(&supply), "{:?}", supply.after[0]);
        // An obstruction is blocked as well, and no price of a short opens it.
        let wall = across_block(Owner::Blockage(0), Class::Fixed);
        assert!(!crosses_block(&wall), "{:?}", wall.after[0]);
        assert!(
            supply.after[0].1.len() >= 2,
            "the way over the rail is by vias on the next layer"
        );
    }

    #[test]
    fn a_pin_of_a_net_is_marked_as_a_pin_and_supply_wiring_as_supply() {
        use super::super::graph::{BLOCKED, FIXED, OBSTRUCT, pin_mark, supply_mark};
        let tech = Arc::new(tech());
        let xs = [0, 2000, 4000];
        let ys = [0, 1200];
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            layer_pitch: 200,
            wrong_way: false,
        };
        let kit = Kit {
            layers: vec![layer(0, true), layer(2, false)],
            pairs: vec![PairVia {
                via: 0,
                cut_lib: 1,
                bottom: rect(-50, -50, 50, 50),
                cut: rect(-30, -30, 30, 30),
                top: rect(-50, -50, 50, 50),
            }],
            xs: &xs,
            ys: &ys,
            pitch: 200,
            tech: &tech,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        let on = |net, r, class| Shape {
            layer: 0,
            owner: Owner::Net(net),
            rect: r,
            class,
            mask: None,
        };
        let marks_of = |shapes: Vec<Shape>, movable: Option<&[u32]>| {
            let (e, _) = Engine::build(Arc::clone(&tech), shapes, Scope::All).unwrap();
            let uses: Vec<LayerUse> = [true, false]
                .iter()
                .map(|_| LayerUse {
                    forced: Vec::new(),
                    coords: Vec::new(),
                })
                .collect();
            let mut g = WindowGraph::build(&kit, rect(0, 0, 4000, 1200), (0, 0), (2, 1), &uses);
            mark_engine(
                &mut g,
                &kit,
                &e,
                rect(0, 0, 4000, 1200),
                movable,
                &crate::detailed::held::Held::default(),
            );
            g.marks.wire_short.clone()
        };
        let shapes = vec![
            on(3, rect(300, 500, 700, 600), Class::Fixed),
            on(9, rect(2300, 500, 2700, 600), Class::Special),
        ];
        for movable in [None, Some(&[3u32][..])] {
            let m = marks_of(shapes.clone(), movable);
            assert!(m.contains(&pin_mark(3)), "{movable:?}");
            assert!(m.contains(&supply_mark(9)), "{movable:?}");
        }
        // A pin of a net that is not a member is a fixed shape for the members.
        let m = marks_of(shapes.clone(), Some(&[1]));
        assert!(m.contains(&FIXED) && !m.contains(&pin_mark(3)));
        // A supply via only costs the fixed price: no block, free for its own net.
        let via = vec![on(9, rect(300, 500, 700, 600), Class::SpecialVia)];
        let m = marks_of(via, None);
        assert!(m.contains(&pin_mark(9)) && !m.contains(&supply_mark(9)));
        // An obstruction blocks; a pin over it unblocks it, and metal of a net does not.
        let obs = |net| {
            let mut v = vec![Shape {
                layer: 0,
                owner: Owner::Obstruction(0),
                rect: rect(300, 500, 700, 600),
                class: Class::Fixed,
                mask: None,
            }];
            v.extend(net);
            v
        };
        assert!(marks_of(obs(None), None).contains(&OBSTRUCT));
        let m = marks_of(
            obs(Some(on(3, rect(300, 500, 700, 600), Class::Fixed))),
            None,
        );
        assert!(m.contains(&FIXED) && !m.contains(&pin_mark(3)));
        assert!(!m.contains(&OBSTRUCT) && !m.contains(&BLOCKED));
        let m = marks_of(
            obs(Some(on(3, rect(300, 500, 700, 600), Class::Routed))),
            None,
        );
        assert!(m.contains(&BLOCKED));
        // The blocked cost of the reference: 32 x width x 20 once, in units of 1/16 pitch.
        assert_eq!(
            super::super::window::block_cost(&kit, 0),
            32 * 20 * 100 * 16 / 200
        );
        // A rail over a signal pin is blocked.
        let over = vec![
            on(3, rect(300, 500, 700, 600), Class::Fixed),
            on(9, rect(300, 500, 700, 600), Class::Special),
        ];
        assert!(marks_of(over, None).contains(&BLOCKED));
    }

    #[test]
    fn the_rip_set_of_each_mode_holds_every_net_of_the_clip_and_starts_empty_the_nets_of_the_mode()
    {
        let tech = Arc::new(tech());
        let xs = [0, 2000, 4000];
        let ys = [0, 1200];
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            layer_pitch: 200,
            wrong_way: false,
        };
        let kit = Kit {
            layers: vec![layer(0, true), layer(2, false)],
            pairs: vec![PairVia {
                via: 0,
                cut_lib: 1,
                bottom: rect(-50, -50, 50, 50),
                cut: rect(-30, -30, 30, 30),
                top: rect(-50, -50, 50, 50),
            }],
            xs: &xs,
            ys: &ys,
            pitch: 200,
            tech: &tech,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        let on = |layer, net, r| Shape {
            layer,
            owner: Owner::Net(net),
            rect: r,
            class: Class::Routed,
            mask: None,
        };
        // The marker (a short of nets 1 and 2) is at x 1000..1100, y 500..600 on layer 0.
        let shapes = vec![
            on(0, 1, rect(0, 500, 1050, 600)),
            on(0, 2, rect(1050, 400, 1100, 700)),
            // 200 from the marker: two widths, near.
            on(0, 3, rect(1300, 500, 1350, 600)),
            // 300 from it: far.
            on(0, 4, rect(1400, 500, 2000, 600)),
            // On the layer above, right over the marker: a member, not near.
            on(2, 5, rect(1000, 0, 1100, 1200)),
            // A cut of net 6 next to the marker: the cut layer is the marker's layer on a cut
            // marker only.
            on(1, 6, rect(1000, 500, 1060, 560)),
            on(0, 6, rect(900, 450, 1160, 610)),
        ];
        let e = sc_drc::Store::build(Arc::clone(&tech), shapes, Scope::Routed).unwrap();
        let viols = vec![Violation {
            layer: 0,
            rect: rect(1000, 500, 1100, 600),
            rule: Rule::Short,
            owners: [Some(Owner::Net(1)), Some(Owner::Net(2))],
            measure: None,
        }];
        let w = RWin {
            lo: (0, 0),
            hi: (1, 0),
            rect: rect(0, 0, 4000, 1200),
            colour: 0,
            viols: vec![0],
        };
        let index_of = |id: u32| Some(id);
        // Every net with metal in the clip is a member, and the owners are marked, in every mode.
        // `All` starts every one of them empty.
        let got = ripped_of(&kit, &e, &w, &viols, &index_of, RipUp::All);
        assert_eq!(
            got,
            [
                (1, true, true),
                (2, true, true),
                (3, false, true),
                (4, false, true),
                (5, false, true),
                (6, false, true)
            ]
        );
        // `Drc` starts none empty: the owners are the start of the queue.
        let got = ripped_of(&kit, &e, &w, &viols, &index_of, RipUp::Drc);
        assert_eq!(
            got,
            [
                (1, true, false),
                (2, true, false),
                (3, false, false),
                (4, false, false),
                (5, false, false),
                (6, false, false)
            ]
        );
        // `NearDrc` starts empty the nets with a shape on the layer of the marker within two
        // widths of it: the owners (their shapes are at the marker), net 3 (200 away), net 6 (its
        // metal covers the marker); not net 4 (300 away) and not net 5 (on the layer above).
        let got = ripped_of(&kit, &e, &w, &viols, &index_of, RipUp::NearDrc);
        assert_eq!(
            got,
            [
                (1, true, true),
                (2, true, true),
                (3, false, true),
                (4, false, false),
                (5, false, false),
                (6, false, true)
            ]
        );
        // A marker on the cut layer is searched on the cut layer only (the width of a cut is 60,
        // two widths 120): net 6 with the cut at the marker, no metal.
        let cut: Vec<Violation> = viols.iter().map(|v| Violation { layer: 1, ..*v }).collect();
        let got = ripped_of(&kit, &e, &w, &cut, &index_of, RipUp::NearDrc);
        assert_eq!(
            got,
            [
                (1, true, false),
                (2, true, false),
                (3, false, false),
                (4, false, false),
                (5, false, false),
                (6, false, true)
            ]
        );
    }

    /// A fixed shape that every route of the victim meets, so that it cannot be cleared.
    fn wall(x0: i32, x1: i32) -> Shape {
        Shape {
            layer: 0,
            owner: Owner::Blockage(1),
            rect: rect(x0, 0, x1, 1200),
            class: Class::Fixed,
            mask: None,
        }
    }

    #[test]
    fn a_failed_search_in_an_empty_clip_puts_the_old_metal_back_and_the_others_still_count() {
        // `X` cannot be routed again (no node at its first pin): its old metal must be in the
        // clip again for the count of the final state, and `Y` clears its short on its own.
        let x = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: true,
        };
        let y = Spec {
            net: 3,
            terms: vec![t(500, 1100, 0), t(3500, 1100, 0)],
            wires: vec![h(0, 500, 3500, 1100)],
            vias: Vec::new(),
            blind: false,
        };
        let fixed = [
            Shape {
                layer: 0,
                owner: Owner::Blockage(0),
                rect: rect(1900, 300, 2100, 700),
                class: Class::Fixed,
                mask: None,
            },
            Shape {
                layer: 0,
                owner: Owner::Blockage(1),
                rect: rect(1900, 1000, 2100, 1200),
                class: Class::Fixed,
                mask: None,
            },
        ];
        let phase = row_of(RipUp::NearDrc);
        let c = clip(&[x, y], &fixed, &phase, rect(0, 0, 4000, 1200));
        assert_eq!((c.before, c.now), (2, 1));
        assert!(!c.out.2, "the clip was refused");
        assert!(c.out.0[0].is_none(), "the net that failed has new metal");
        assert!(c.out.0[1].is_some(), "the other net did not move");
        assert_eq!(c.after[0].0, vec![h(0, 500, 3500, 500)]);
    }

    #[test]
    fn a_clip_as_good_as_its_start_is_written_back() {
        // The victim cannot be cleared: every route meets the wall, the final state is the start.
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let area = rect(0, 0, 4000, 1200);
        for mode in [RipUp::NearDrc, RipUp::All] {
            let c = clip(
                std::slice::from_ref(&a),
                &[wall(1900, 2100)],
                &row_of(mode),
                area,
            );
            assert_eq!((c.before, c.now), (1, 1), "{mode:?}");
            assert!(
                !c.out.2,
                "a clip as good as its start was refused: {mode:?}"
            );
            assert!(c.out.0[0].is_some(), "{mode:?}");
        }
    }

    /// A net with a clean detour over a low wall and two nets that short each other where their
    /// searches fail: the clip starts with one violation. A reroute of the first net with a
    /// cheap short crosses the wall and ends with two.
    fn worse_world() -> (Vec<Spec>, Vec<Shape>) {
        let wire = |x0, x1, y| h(0, x0, x1, y);
        let stuck = |net| Spec {
            net,
            terms: vec![t(3700, 300, 0), t(3900, 300, 0)],
            wires: vec![wire(3700, 3900, 300)],
            vias: Vec::new(),
            blind: true,
        };
        let detour = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![wire(500, 3500, 1100)],
            vias: vec![
                via_at(500, 500),
                via_at(500, 1100),
                via_at(3500, 1100),
                via_at(3500, 500),
            ],
            blind: false,
        };
        let detour = Spec {
            wires: vec![
                wire(500, 3500, 1100),
                v(1, 500, 500, 1100),
                v(1, 3500, 500, 1100),
            ],
            ..detour
        };
        let low = Shape {
            layer: 0,
            owner: Owner::Pin(0, 0),
            rect: rect(1900, 0, 2100, 800),
            class: Class::Fixed,
            mask: None,
        };
        (vec![detour, stuck(2), stuck(3)], vec![low])
    }

    #[test]
    fn a_clip_that_ends_worse_is_refused_and_one_that_rips_every_net_may_end_five_times_worse() {
        let (specs, fixed) = worse_world();
        let empties = [true, false, false];
        // One try per net and a cheap conflict: the reroute of the first net crosses the wall, so
        // the final state has one violation more than the start.
        let once = |mode| Row {
            maze_end_iter: 1,
            ..row_of(mode)
        };
        let near = clip_priced(&specs, &fixed, &once(RipUp::NearDrc), &empties, (1, 1));
        // The clip ended with two violations from one and was refused: its old metal stays.
        assert!(near.out.2, "a clip that ended worse was written back");
        assert!(near.out.0.iter().all(Option::is_none));
        assert_eq!((near.before, near.now), (1, 1), "the old metal stays");
        let all = clip_priced(&specs, &fixed, &once(RipUp::All), &[], (1, 1));
        assert_eq!((all.before, all.now), (1, 2));
        assert!(
            !all.out.2,
            "an All clip with two violations from one was refused"
        );
        assert!(all.out.0[0].is_some(), "the detour was not routed again");
    }

    #[test]
    fn a_clip_that_ends_worse_goes_back_to_its_best_state() {
        // Net 1 loses its short in the first route. Net 2 then leaves its one short for a route
        // over three walls, so the clip ends with three violations from two; the state
        // between the two routes has one.
        let first = Spec {
            net: 1,
            terms: vec![t(100, 100, 1), t(100, 1100, 1)],
            wires: vec![
                v(1, 300, 100, 1100),
                h(0, 100, 300, 100),
                h(0, 100, 300, 1100),
            ],
            vias: vec![
                via_at(100, 100),
                via_at(300, 100),
                via_at(300, 1100),
                via_at(100, 1100),
            ],
            blind: false,
        };
        let second = Spec {
            net: 2,
            terms: vec![t(700, 500, 0), t(3500, 500, 0)],
            wires: vec![
                h(0, 700, 3500, 1100),
                v(1, 700, 500, 1100),
                v(1, 3500, 500, 1100),
            ],
            vias: vec![
                via_at(700, 500),
                via_at(700, 1100),
                via_at(3500, 1100),
                via_at(3500, 500),
            ],
            blind: false,
        };
        let shape = |layer, owner, r| Shape {
            layer,
            owner,
            rect: r,
            class: Class::Fixed,
            mask: None,
        };
        let fixed = [
            shape(2, Owner::Blockage(0), rect(260, 500, 340, 700)),
            shape(0, Owner::Blockage(1), rect(1260, 1060, 1340, 1140)),
            shape(0, Owner::Pin(0, 0), rect(1900, 0, 2100, 800)),
            shape(0, Owner::Pin(0, 1), rect(2300, 0, 2500, 800)),
            shape(0, Owner::Pin(0, 2), rect(2700, 0, 2900, 800)),
        ];
        let once = Row {
            maze_end_iter: 1,
            ..row_of(RipUp::Drc)
        };
        let old = second.wires.clone();
        let c = clip_priced(&[first, second], &fixed, &once, &[], (1, 1));
        assert!(!c.out.2, "the clip was refused");
        assert_eq!((c.before, c.now), (2, 1));
        assert_eq!((c.out.5.init, c.out.5.after), (2, 1));
        assert!(c.out.0[0].is_some(), "the better route was dropped");
        assert!(c.out.0[1].is_none(), "the worse route was kept");
        assert_eq!(c.after[1].0, old);
    }

    #[test]
    fn a_route_that_did_not_change_is_still_checked_and_queues_the_net_again() {
        // A blockage lies over the pin of the net: every route shorts it, and a reroute gives
        // the same wire. The reference checks after every route, changed or not, so the net
        // that still owns the violation goes to the queue again until it has been routed as often
        // as the row allows.
        let spec = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(1500, 500, 0)],
            wires: vec![h(0, 500, 1500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let block = Shape {
            layer: 0,
            owner: Owner::Blockage(1),
            rect: rect(450, 450, 550, 550),
            class: Class::Fixed,
            mask: None,
        };
        let row = row_of(RipUp::Drc);
        let c = clip(&[spec], &[block], &row, rect(0, 0, 4000, 1200));
        assert_eq!(c.before, 1);
        assert_eq!(c.out.4, row.maze_end_iter, "{}", c.out.4);
    }

    #[test]
    fn a_cancel_inside_a_clip_ends_its_searches_and_leaves_the_old_metal() {
        let spec = Spec {
            net: 0,
            terms: vec![t(500, 500, 0), t(1500, 500, 0)],
            wires: vec![h(0, 500, 1500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let block = Shape {
            layer: 0,
            owner: Owner::Blockage(1),
            rect: rect(450, 450, 550, 550),
            class: Class::Fixed,
            mask: None,
        };
        let row = row_of(RipUp::Drc);
        let area = rect(0, 0, 4000, 1200);
        let free = clip(std::slice::from_ref(&spec), &[block], &row, area);
        assert!(free.pops > 0, "the search of the free run takes nodes");
        // The cancel is there when the first search starts: no node is taken, the net keeps its
        // metal and the clip does not go on to the next tries of the row.
        let job = craft_kernel::Job::new(None);
        job.cancel();
        WATCH.with_borrow_mut(|w| *w = Some(job));
        let cut = clip(&[spec], &[block], &row, area);
        WATCH.with_borrow_mut(|w| *w = None);
        assert_eq!(cut.pops, 0);
        assert!(cut.out.0.iter().all(Option::is_none), "no route is written");
        assert!(
            free.out.4 > 1 && cut.out.4 <= 1,
            "{} against {}",
            cut.out.4,
            free.out.4
        );
    }

    #[test]
    fn the_first_iteration_is_written_back_whatever_it_ends_with() {
        let (specs, fixed) = worse_world();
        let empties = [true, false, false];
        let once = Row {
            maze_end_iter: 1,
            ..row_of(RipUp::NearDrc)
        };
        let area = rect(0, 0, 4000, 1200);
        let run = |first| {
            row0(
                tech(),
                &specs,
                &fixed,
                &once,
                area,
                area,
                &empties,
                (1, 1),
                first,
            )
        };
        // The same clip as above ends worse than it started: refused as a repair clip, written
        // back as the first iteration, which has no old metal to go back to.
        let repair = run(false);
        assert!(repair.out.2 && repair.out.0.iter().all(Option::is_none));
        let first = run(true);
        assert!(!first.out.2, "the first iteration was refused");
        assert!(first.out.0.iter().any(Option::is_some));
        assert!(
            first.now > first.before,
            "{} of {}",
            first.now,
            first.before
        );
    }

    #[test]
    fn a_clip_is_counted_over_its_edge_not_only_by_the_low_corner_of_the_violation() {
        // A wire that reaches over the clip's left edge shorts a fixed shape there: the shorted
        // rectangle starts left of the clip, so the count of the clip alone never sees it.
        let tech = Arc::new(tech());
        let z = Shape {
            layer: 0,
            owner: Owner::Blockage(0),
            rect: rect(1900, 450, 2100, 650),
            class: Class::Fixed,
            mask: None,
        };
        let wire = |x0: i32| Shape {
            layer: 0,
            owner: Owner::Net(7),
            rect: rect(x0, 450, 3000, 550),
            class: Class::Routed,
            mask: None,
        };
        let (mut e, _) =
            Engine::build(Arc::clone(&tech), vec![z, wire(2200)], Scope::Routed).unwrap();
        let clip_rect = rect(2000, 0, 4000, 1200);
        let area = grown(clip_rect, 200);
        let (_, parts) = super::edit_with_parts(&mut e, &[1], &[wire(1950)], 50, area);
        let in_clip = super::now_in(&e, &parts, clip_rect);
        let over_edge = super::now_in(&e, &parts, area);
        assert_eq!(in_clip.len(), 0, "{in_clip:?}");
        assert_eq!(over_edge.len(), 1, "{over_edge:?}");
    }

    #[test]
    fn a_failed_search_then_the_state_counts_whichever_member_comes_first() {
        // The same world with the failing net last: the final state counts the old metal of the net
        // whose search failed, whichever member comes first.
        let x = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: true,
        };
        let y = Spec {
            net: 3,
            terms: vec![t(500, 1100, 0), t(3500, 1100, 0)],
            wires: vec![h(0, 500, 3500, 1100)],
            vias: Vec::new(),
            blind: false,
        };
        let fixed = [
            Shape {
                layer: 0,
                owner: Owner::Blockage(0),
                rect: rect(1900, 300, 2100, 700),
                class: Class::Fixed,
                mask: None,
            },
            Shape {
                layer: 0,
                owner: Owner::Blockage(1),
                rect: rect(1900, 1000, 2100, 1200),
                class: Class::Fixed,
                mask: None,
            },
        ];
        let phase = row_of(RipUp::NearDrc);
        let c = clip(&[y, x], &fixed, &phase, rect(0, 0, 4000, 1200));
        assert_eq!((c.before, c.now), (2, 1));
        assert!(!c.out.2, "the clip was refused");
        assert!(c.out.0[0].is_some() && c.out.0[1].is_none());
    }

    #[test]
    fn a_net_whose_old_metal_comes_back_after_a_failed_search_is_rerouted_by_the_net_it_shorts() {
        // `Y` runs first and goes straight; `X` cannot be routed, its old metal returns and shorts
        // `Y`, whose violation is a marker now, and `Y` is queued again and goes round.
        let y = Spec {
            net: 3,
            terms: vec![t(1100, 500, 1), t(2900, 500, 1)],
            wires: vec![h(0, 1100, 2900, 500)],
            vias: vec![via_at(1100, 500), via_at(2900, 500)],
            blind: false,
        };
        let x = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: true,
        };
        let phase = row_of(RipUp::NearDrc);
        let c = clip(&[y, x], &[], &phase, rect(0, 0, 4000, 1200));
        assert!(c.before > 0);
        assert_eq!(c.now, 0, "the net was not queued again");
        assert!(c.out.0[0].is_some() && c.out.0[1].is_none());
    }

    #[test]
    fn a_violation_left_of_the_clip_is_the_clips_when_it_counts_over_its_area() {
        // A stub of the net reaches left over the clip's edge and shorts a fixed shape there: the
        // short starts left of the clip and meets its area.
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 100, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let z = Shape {
            layer: 0,
            owner: Owner::Blockage(0),
            rect: rect(0, 450, 120, 550),
            class: Class::Fixed,
            mask: None,
        };
        let phase = row_of(RipUp::NearDrc);
        let win = rect(100, 0, 4000, 1200);
        let grown_area = rect(0, 0, 4000, 1200);
        let c = clip_in(&[a], &[z], &phase, grown_area, win, &[], (1024, 1));
        assert_eq!((c.before, c.now), (1, 0));
        assert!(c.out.1 > 0 && !c.out.2, "{:?}", (c.out.1, c.out.2));
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 100, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        // The short meets the area of the clip at its edge, so it is the clip's whatever its
        // owning point.
        let c = clip_in(&[a], &[z], &phase, win, win, &[], (1024, 1));
        assert!(c.out.1 > 0, "a violation that meets the area is the clip's");
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 100, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        // A clip that starts right of the short has none of its own.
        let right = rect(200, 0, 4000, 1200);
        let c = clip_in(&[a], &[z], &phase, right, right, &[], (1024, 1));
        assert_eq!(c.out.1, 0, "a clip with no violation of its own searched");
    }
}

#[cfg(test)]
mod decay_tests {
    use super::{Extra, bump, decay};

    /// The decay of the listed counts equals a decay of every count, after any mix of markers and
    /// decays (fixed seed).
    #[test]
    fn the_decay_of_the_counts_above_zero_equals_the_decay_of_every_count() {
        let mut e = Extra {
            wire: vec![0; 64],
            via: vec![0; 80],
            across: vec![vec![0; 16], Vec::new(), vec![0; 24]],
            on: Vec::new(),
        };
        let mut dense = e.clone();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..400 {
            for _ in 0..next(6) {
                let (kind, i) = match next(3) {
                    0 => (0, next(64)),
                    1 => (1, next(80)),
                    _ if next(2) == 0 => (2, next(16)),
                    _ => (4, next(24)),
                };
                bump(&mut e, kind, i);
                bump(&mut dense, kind, i);
            }
            decay(&mut e, 0.95);
            let scale = |v: &mut u32| *v = (*v as f32 * 0.95) as u32;
            dense.wire.iter_mut().for_each(scale);
            dense.via.iter_mut().for_each(scale);
            dense.across.iter_mut().flatten().for_each(scale);
            assert_eq!(
                (&e.wire, &e.via, &e.across),
                (&dense.wire, &dense.via, &dense.across)
            );
            let mut listed = e.on.clone();
            listed.sort_unstable();
            listed.dedup();
            assert_eq!(listed.len(), e.on.len(), "a count is listed once");
            let above = e.wire.iter().filter(|&&v| v > 0).count()
                + e.via.iter().filter(|&&v| v > 0).count()
                + e.across.iter().flatten().filter(|&&v| v > 0).count();
            assert_eq!(e.on.len(), above, "every count above zero is listed");
        }
    }
}

#[cfg(test)]
mod recheck_tests {
    use std::sync::Arc;

    use craft_api::live::Live;
    use craft_core::geom::{Point, Rect};
    use craft_db::library::{Direction, Layer, LayerKind, LayerRules, Spacing, SpacingRule};
    use craft_kernel::Job;
    use sc_drc::{Class, Owner, Scope, Shape, Store, Tech, Violation};

    use super::{TileIndex, Violations, recheck};
    use crate::access::Phased;

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    fn tech() -> Arc<Tech> {
        let layers = [Layer {
            masks: None,
            name: "m1".to_owned(),
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }];
        let mut rules = vec![LayerRules::default(); 1];
        rules[0].spacing.push(Spacing {
            min: 150,
            rule: SpacingRule::Plain,
        });
        Arc::new(Tech::new(&layers, &rules, 1000, 1).0)
    }

    fn wire(net: u32, r: Rect) -> Shape {
        Shape {
            layer: 0,
            owner: Owner::Net(net),
            rect: r,
            class: Class::Routed,
            mask: None,
        }
    }

    /// Two tiles side by side. Net 2 has a wire in one of them near their edge and net 1 gets a
    /// wire in the other, 110 from it across the edge, where the spacing is 150. The regions of
    /// the edit hold the new wire only, so the violation across the edge is found through the
    /// reach.
    fn edit_across_the_edge(new_in_left: bool) -> (Vec<Violation>, Vec<Violation>) {
        let tech = tech();
        let tiles = vec![rect(0, 0, 1000, 1000), rect(1000, 0, 2000, 1000)];
        let (old, new) = if new_in_left {
            (rect(1100, 400, 1500, 500), rect(850, 400, 990, 500))
        } else {
            (rect(500, 400, 900, 500), rect(1010, 400, 1150, 500))
        };
        let mut store = Store::build(
            Arc::clone(&tech),
            vec![wire(2, old), wire(1, rect(100, 700, 200, 800))],
            Scope::Routed,
        )
        .unwrap();
        let mut by_tile: Vec<Vec<Violation>> = tiles
            .iter()
            .map(|t| store.check_window(*t).unwrap().violations)
            .collect();
        let mut cur = Violations::new(&by_tile);
        assert_eq!(cur.list, Vec::<Violation>::new());
        let (_, mut dirty) = store.edit_rects(&[], &[wire(1, new)]);
        let index = TileIndex::new(&tiles);
        let live = Live::none();
        let job = Job::default();
        recheck(
            (&Phased(&live), &job),
            &store,
            (&tiles, &index, tech.max_edit_reach() + 2),
            &mut dirty,
            (&mut by_tile, &mut cur),
        )
        .unwrap();
        let mut full: Vec<Violation> = tiles
            .iter()
            .flat_map(|t| store.check_window(*t).unwrap().violations)
            .collect();
        full.sort_unstable();
        (cur.list, full)
    }

    /// A layer with a corner spacing rule of 30 (the rule of the upper layers of a fine
    /// technology: two convex corners that face each other).
    fn corner_tech() -> Arc<Tech> {
        use craft_db::library::{CornerKind, CornerSpacing, CornerSpacingRow};
        let layers = [Layer {
            masks: None,
            name: "m1".to_owned(),
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }];
        let mut rules = vec![LayerRules::default(); 1];
        rules[0].corner_spacing.push(CornerSpacing {
            corner: CornerKind::Convex {
                same_mask: false,
                only: None,
                except_eol: None,
            },
            except_same: None,
            rows: vec![CornerSpacingRow {
                width: 0,
                spacing: 30,
                spacing2: None,
            }],
        });
        Arc::new(Tech::new(&layers, &rules, 1000, 1).0)
    }

    /// A long wire of net 1 across the edge of two tiles, and metal of net 2 that lands at its
    /// lower right corner, 15 away in both directions: the violation is at that corner, a tile away
    /// from the start of the edge, and the edit is beside it only.
    fn corner_across_the_edge(land: bool) -> (Vec<Violation>, Vec<Violation>) {
        let tech = corner_tech();
        let tiles = vec![rect(0, -500, 1000, 500), rect(1000, -500, 2000, 500)];
        let wire_1 = wire(1, rect(500, 0, 1500, 100));
        let other = wire(2, rect(1515, -215, 1615, -15));
        let first = if land {
            vec![wire_1]
        } else {
            vec![wire_1, other]
        };
        let mut store = Store::build(Arc::clone(&tech), first, Scope::Routed).unwrap();
        let mut by_tile: Vec<Vec<Violation>> = tiles
            .iter()
            .map(|t| store.check_window(*t).unwrap().violations)
            .collect();
        let mut cur = Violations::new(&by_tile);
        assert_eq!(cur.list.is_empty(), land);
        let (mut dirty, ids) = if land {
            let (_, d) = store.edit_rects(&[], &[other]);
            (d, Vec::new())
        } else {
            // The other metal leaves: its shape is the second.
            let (_, d) = store.edit_rects(&[1], &[]);
            (d, vec![1])
        };
        assert!(ids.len() < 2);
        let index = TileIndex::new(&tiles);
        let live = Live::none();
        let job = Job::default();
        recheck(
            (&Phased(&live), &job),
            &store,
            (&tiles, &index, tech.max_edit_reach() + 2),
            &mut dirty,
            (&mut by_tile, &mut cur),
        )
        .unwrap();
        let mut full: Vec<Violation> = tiles
            .iter()
            .flat_map(|t| store.check_window(*t).unwrap().violations)
            .collect();
        full.sort_unstable();
        (cur.list, full)
    }

    /// A layer with a minimum step of 60: the rules of a polygon are owned at its anchor.
    fn step_tech() -> Arc<Tech> {
        let layers = [Layer {
            masks: None,
            name: "m1".to_owned(),
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }];
        let mut rules = vec![LayerRules::default(); 1];
        rules[0].min_step.push(craft_db::library::MinStep {
            length: 60,
            kind: None,
            length_sum: None,
            max_edges: None,
        });
        Arc::new(Tech::new(&layers, &rules, 1000, 1).0)
    }

    /// A wire of 5000 across three tiles; a stub of 40 by 50 at its far end makes steps that are
    /// too short. The polygon is owned at its anchor, in the first tile, and the edit is in the
    /// last.
    fn step_at_the_far_end(land: bool) -> (Vec<Violation>, Vec<Violation>) {
        let tech = step_tech();
        let tiles = vec![
            rect(0, -500, 2000, 500),
            rect(2000, -500, 4000, 500),
            rect(4000, -500, 6000, 500),
        ];
        let long = wire(1, rect(100, 0, 5000, 100));
        let stub = wire(1, rect(4960, 100, 5000, 150));
        let first = if land { vec![long] } else { vec![long, stub] };
        let mut store = Store::build(Arc::clone(&tech), first, Scope::Routed).unwrap();
        let mut by_tile: Vec<Vec<Violation>> = tiles
            .iter()
            .map(|t| store.check_window(*t).unwrap().violations)
            .collect();
        let mut cur = Violations::new(&by_tile);
        assert_eq!(cur.list.is_empty(), land);
        let (_, mut dirty) = if land {
            store.edit_rects(&[], &[stub])
        } else {
            store.edit_rects(&[1], &[])
        };
        let index = TileIndex::new(&tiles);
        let live = Live::none();
        let job = Job::default();
        recheck(
            (&Phased(&live), &job),
            &store,
            (&tiles, &index, tech.max_edit_reach() + 2),
            &mut dirty,
            (&mut by_tile, &mut cur),
        )
        .unwrap();
        let mut full: Vec<Violation> = tiles
            .iter()
            .flat_map(|t| store.check_window(*t).unwrap().violations)
            .collect();
        full.sort_unstable();
        (cur.list, full)
    }

    /// Metal on the other side of a line end, 650 from the marker of a keep-out rule with
    /// `EXCEPTNOOPPSIDEMETAL`, lands in the other tile: the exception no longer holds.
    #[test]
    fn metal_that_ends_a_keep_out_exception_is_seen_from_the_other_tile() {
        use craft_db::library::{EolKeepOut, KeepOutClauses};
        let layers = [Layer {
            masks: None,
            name: "m1".to_owned(),
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }];
        let mut rules = vec![LayerRules::default(); 1];
        rules[0].eol_keepout.push(EolKeepOut {
            eol_width: 120,
            backward: 30,
            side: 80,
            forward: 200,
            except_within: None,
            corner_only: true,
            mask: None,
            clauses: KeepOutClauses {
                except_no_opposite_side: Some((50, 900, 250)),
                ..KeepOutClauses::default()
            },
        });
        let tech = Arc::new(Tech::new(&layers, &rules, 1000, 1).0);
        let tiles = vec![rect(0, -500, 2000, 2500), rect(2000, -500, 4000, 2500)];
        let first = vec![
            wire(1, rect(2100, 0, 2200, 1000)),
            wire(2, rect(2230, 1150, 2380, 1600)),
        ];
        let mut store = Store::build(Arc::clone(&tech), first, Scope::Routed).unwrap();
        let mut by_tile: Vec<Vec<Violation>> = tiles
            .iter()
            .map(|t| store.check_window(*t).unwrap().violations)
            .collect();
        let mut cur = Violations::new(&by_tile);
        assert_eq!(cur.list, []);
        let (_, mut dirty) = store.edit_rects(&[], &[wire(3, rect(1300, 500, 1450, 960))]);
        let index = TileIndex::new(&tiles);
        let live = Live::none();
        let job = Job::default();
        recheck(
            (&Phased(&live), &job),
            &store,
            (&tiles, &index, tech.max_edit_reach() + 2),
            &mut dirty,
            (&mut by_tile, &mut cur),
        )
        .unwrap();
        assert_eq!(cur.list.len(), 1, "{:?}", cur.list);
    }

    #[test]
    fn a_step_made_at_the_far_end_of_a_long_polygon_is_found_in_the_tile_of_its_anchor() {
        let (found, full) = step_at_the_far_end(true);
        assert!(!full.is_empty(), "{full:?}");
        assert_eq!(found, full);
    }

    #[test]
    fn a_step_taken_away_at_the_far_end_of_a_long_polygon_leaves_the_tile_of_its_anchor() {
        let (found, full) = step_at_the_far_end(false);
        assert_eq!(full, Vec::<Violation>::new());
        assert_eq!(found, full);
    }

    /// The parallel metal that lands beyond a line end, with the facing shape on the other side:
    /// the violation is 269 from the edit, and the halo of the layer is less.
    #[test]
    fn the_parts_of_an_edit_hold_an_end_of_line_violation_as_far_as_the_reach_of_an_edit() {
        use craft_db::library::{ParallelEdge, Spacing, SpacingRule};
        let layers = [Layer {
            masks: None,
            name: "m1".to_owned(),
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }];
        let mut rules = vec![LayerRules::default(); 1];
        rules[0].spacing.push(Spacing {
            min: 40,
            rule: SpacingRule::EndOfLine {
                width: 120,
                within: 90,
                parallel: Some(ParallelEdge {
                    space: 100,
                    within: 90,
                    two_edges: true,
                }),
            },
        });
        let tech = Arc::new(Tech::new(&layers, &rules, 1000, 1).0);
        // The cells of the regions have a side of twice the reach: the layout moves by every
        // offset, so a violation beyond the reach is outside whatever the cells are.
        for dx in (0..800).step_by(10) {
            let right = rect(181 + dx, 1000, 281 + dx, 1100);
            let shapes = vec![
                wire(1, rect(dx, 0, 118 + dx, 1000)),
                wire(2, rect(-188 + dx, 1030, -88 + dx, 1130)),
                wire(3, right),
                wire(4, rect(-281 + dx, 1000, -181 + dx, 1100)),
            ];
            let store = Store::build(Arc::clone(&tech), shapes, Scope::Routed).unwrap();
            let all = rect(-2000, -2000, 4000, 2000);
            let found = store.check_window(all).unwrap().violations;
            let v = found
                .iter()
                .find(|v| v.rule == sc_drc::Rule::EolSpacing)
                .expect("the line end is violated");
            let parts = super::parts_of(&tech, 0, all, std::iter::once((0, right)));
            assert!(
                super::in_parts(&parts, v),
                "dx {dx}: {v:?} not in {parts:?}"
            );
        }
    }

    #[test]
    fn metal_that_lands_at_the_far_corner_of_a_long_edge_makes_the_corner_violation_found() {
        let (found, full) = corner_across_the_edge(true);
        assert_eq!(full.len(), 1, "{full:?}");
        assert_eq!(found, full);
    }

    #[test]
    fn metal_that_leaves_the_far_corner_of_a_long_edge_takes_the_corner_violation_away() {
        let (found, full) = corner_across_the_edge(false);
        assert_eq!(full, Vec::<Violation>::new());
        assert_eq!(found, full);
    }

    #[test]
    fn an_edit_next_to_a_tile_edge_finds_the_violation_the_other_tile_owns() {
        for new_in_left in [true, false] {
            let (found, full) = edit_across_the_edge(new_in_left);
            assert_eq!(found.len(), 1, "left {new_in_left}: {found:?}");
            assert_eq!(found, full, "left {new_in_left}");
        }
    }
}

#[cfg(test)]
mod scope_tests {
    //! After the edit of a colour and the check again of the tiles it touched, the violations of
    //! every tile are those of a check of every tile, on a technology with plain spacing,
    //! end-of-line, keep-out, corner spacing and cut rules and long wires across the tiles.

    use std::sync::Arc;

    use craft_api::live::Live;
    use craft_core::geom::{Point, Rect};
    use craft_db::library::{
        CornerKind, CornerSpacing, CornerSpacingRow, Direction, EolKeepOut, EolParallelEdge,
        EolSpacing, Layer, LayerKind, LayerRules, Spacing, SpacingRule,
    };
    use craft_kernel::Job;
    use sc_drc::{Scope, Shape, Store, Tech, Violation};

    use super::super::graph::{Kit, LayerInfo, PairVia};
    use super::super::{DetailedInput, DetailedLayer, DetailedNet, RoutedVia, RoutedWire};
    use super::{
        NetGeom, RipPlan, TileIndex, ViaBy, Violations, WireBy, recheck, rip_edit, via_shapes,
        wire_shape,
    };
    use crate::access::{AccessVia, Phased, Piece};

    const NETS: u32 = 8;

    fn lcg(state: &mut u64, n: u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*state >> 33) % n
    }

    fn below(st: &mut u64, n: u64) -> i32 {
        i32::try_from(lcg(st, n)).unwrap_or(0)
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn tech() -> Arc<Tech> {
        let l = |name: &str, kind, direction| Layer {
            masks: None,
            name: name.to_owned(),
            kind,
            direction,
            pitch: at(200, 200),
            offset: at(0, 0),
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let layers = [
            l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
            l("v1", LayerKind::Cut, None),
            l("m2", LayerKind::Routing, Some(Direction::Vertical)),
        ];
        let mut rules = vec![LayerRules::default(); 3];
        for r in [0, 2] {
            // Rules of the polygon: its anchor, not the feature, owns the violation.
            rules[r].min_step.push(craft_db::library::MinStep {
                length: 60,
                kind: None,
                length_sum: None,
                max_edges: None,
            });
            rules[r]
                .min_enclosed_area
                .push(craft_db::library::MinEnclosedArea {
                    area_um2: 0.05,
                    width: None,
                });
            rules[r].spacing.push(Spacing {
                min: 150,
                rule: SpacingRule::Plain,
            });
            rules[r].eol_spacing.push(EolSpacing {
                space: 220,
                eol_width: 160,
                exact_width: false,
                wrong_dir_space: None,
                opposite_width: None,
                within: 240,
                wrong_dir_within: None,
                same_mask: false,
                end_prl: None,
                end_to_end: None,
                length: None,
                parallel_edge: Some(EolParallelEdge {
                    subtract_eol_width: false,
                    space: 260,
                    within: 120,
                    prl: None,
                    min_length: None,
                    two_edges: false,
                    same_metal: false,
                    non_eol_corner_only: false,
                    parallel_same_mask: false,
                }),
                enclose_cut: None,
            });
            rules[r].eol_keepout.push(EolKeepOut {
                eol_width: 160,
                backward: 100,
                side: 90,
                forward: 240,
                except_within: None,
                corner_only: false,
                mask: None,
                clauses: craft_db::library::KeepOutClauses::default(),
            });
            rules[r].corner_spacing.push(CornerSpacing {
                corner: CornerKind::Convex {
                    same_mask: false,
                    only: None,
                    except_eol: None,
                },
                except_same: None,
                rows: vec![CornerSpacingRow {
                    width: 0,
                    spacing: 300,
                    spacing2: None,
                }],
            });
        }
        rules[1].spacing.push(Spacing {
            min: 200,
            rule: SpacingRule::Plain,
        });
        Arc::new(Tech::new(&layers, &rules, 1000, 1).0)
    }

    fn input() -> DetailedInput {
        let p = |layer, r| Piece { layer, rect: r };
        DetailedInput {
            vias: vec![AccessVia {
                name: "v12".to_owned(),
                default: true,
                generated: false,
                bottom: 0,
                cut: 1,
                top: 2,
                pieces: vec![
                    p(0, rect(-50, -50, 50, 50)),
                    p(1, rect(-40, -40, 40, 40)),
                    p(2, rect(-50, -50, 50, 50)),
                ],
            }],
            layers: [(0, true), (2, false)]
                .iter()
                .map(|&(lib, horizontal)| DetailedLayer {
                    lib,
                    horizontal,
                    width: 100,
                    tracks: Vec::new(),
                })
                .collect(),
            nets: (0..NETS)
                .map(|id| DetailedNet {
                    id,
                    ..DetailedNet::default()
                })
                .collect(),
            ..DetailedInput::default()
        }
    }

    fn random_wire(st: &mut u64) -> RoutedWire {
        let layer = u8::try_from(lcg(st, 2)).unwrap_or(0);
        let c = below(st, 120) * 50 + 100;
        let a = below(st, 100) * 50 + 100;
        let b = a + below(st, 60) * 50 + 50;
        if layer == 0 {
            RoutedWire {
                layer,
                a: at(a, c),
                b: at(b, c),
            }
        } else {
            RoutedWire {
                layer,
                a: at(c, a),
                b: at(c, b),
            }
        }
    }

    fn random_via(st: &mut u64) -> RoutedVia {
        RoutedVia {
            via: 0,
            at: at(below(st, 120) * 50 + 100, below(st, 120) * 50 + 100),
        }
    }

    /// Lands `wires` and `vias` of `net` in the store as the colour does: one edit, the new
    /// shapes numbered in order, the regions it returns put in `dirty`.
    fn land(
        kit: &Kit<'_>,
        input: &DetailedInput,
        engine: &mut Store,
        (store, n_vias): (&mut [NetGeom], &mut ViaBy),
        (net, wires, vias): (u32, &[RoutedWire], &[RoutedVia]),
        dirty: &mut Vec<Rect>,
    ) {
        let mut add: Vec<Shape> = Vec::new();
        for w in wires {
            add.push(wire_shape(kit, w, net));
        }
        for v in vias {
            via_shapes(input, v, net, &mut add);
        }
        let (ids, d) = engine.edit_rects(&[], &add);
        dirty.extend(d);
        let mut it = ids.into_iter();
        let g = &mut store[net as usize];
        for w in wires {
            if let Some(s) = it.next() {
                g.wires.push((*w, s));
            }
        }
        for v in vias {
            let first = it.next();
            for _ in 1..input.vias[v.via as usize].pieces.len() {
                it.next();
            }
            if let Some(s) = first {
                n_vias.add(v);
                g.vias.push((*v, s));
            }
        }
    }

    /// `rounds` colours of edits on a random layout, each followed by the check of the tiles it
    /// touched; after each the lists of the tiles are those of a check of every tile. `eco`
    /// edits like the reset of a changed net (all its metal goes, new metal is routed); else
    /// a net loses part of its metal and keeps part of it.
    fn run(seed: u64, eco: bool, rounds: u32) {
        let mut st = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x1234;
        let tech = tech();
        let input = input();
        let xs: Vec<i32> = (0..=3).map(|k| k * 2200).collect();
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: Vec::new(),
            layer_pitch: 200,
            wrong_way: false,
        };
        let kit = Kit {
            layers: vec![layer(0, true), layer(2, false)],
            pairs: vec![PairVia {
                via: 0,
                cut_lib: 1,
                bottom: rect(-50, -50, 50, 50),
                cut: rect(-40, -40, 40, 40),
                top: rect(-50, -50, 50, 50),
            }],
            xs: &xs,
            ys: &xs,
            pitch: 200,
            tech: &tech,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        let mut n_vias = ViaBy::new(&input);
        let mut shapes: Vec<Shape> = Vec::new();
        let mut store: Vec<NetGeom> = (0..NETS).map(|_| NetGeom::default()).collect();
        for _ in 0..90 {
            let net = u32::try_from(lcg(&mut st, u64::from(NETS))).unwrap_or(0);
            let first = u32::try_from(shapes.len()).unwrap_or(0);
            if lcg(&mut st, 6) == 0 {
                let v = random_via(&mut st);
                store[net as usize].vias.push((v, first));
                n_vias.add(&v);
                via_shapes(&input, &v, net, &mut shapes);
            } else {
                let w = random_wire(&mut st);
                store[net as usize].wires.push((w, first));
                shapes.push(wire_shape(&kit, &w, net));
            }
        }
        let mut engine = Store::build(Arc::clone(&tech), shapes, Scope::Routed).unwrap();
        let mut tiles: Vec<Rect> = Vec::new();
        for j in 0..3 {
            for i in 0..3 {
                tiles.push(rect(
                    i * 2200 - 300,
                    j * 2200 - 300,
                    i * 2200 + 1900,
                    j * 2200 + 1900,
                ));
            }
        }
        let mut by_tile: Vec<Vec<Violation>> = tiles
            .iter()
            .map(|t| engine.check_window(*t).unwrap().violations)
            .collect();
        let mut cur = Violations::new(&by_tile);
        let index = TileIndex::new(&tiles);
        let (live, job) = (Live::none(), Job::default());
        let reach = tech.max_edit_reach() + 2;
        let mut wire_dbu = WireBy::new(NETS as usize, 2);
        for round in 0..rounds {
            let mut changed: Vec<u32> = Vec::new();
            let mut dirty: Vec<Rect> = Vec::new();
            let mut plans: Vec<Vec<RipPlan>> = Vec::new();
            let mut fresh: Vec<(u32, Vec<RoutedWire>, Vec<RoutedVia>)> = Vec::new();
            let mut nets: Vec<u32> = (0..NETS).collect();
            for _ in 0..=lcg(&mut st, 3) {
                let pick = usize::try_from(lcg(&mut st, nets.len() as u64)).unwrap_or(0);
                let net = nets.remove(pick);
                let g = &store[net as usize];
                let mut p = RipPlan {
                    net,
                    ..RipPlan::default()
                };
                for (w, id) in &g.wires {
                    if eco || lcg(&mut st, 2) == 0 {
                        p.remove_wires.push(*id);
                    } else if lcg(&mut st, 2) == 0 {
                        p.keep.push(*w);
                    }
                }
                for (_, id) in &g.vias {
                    if eco || lcg(&mut st, 2) == 0 {
                        p.remove_vias.push(*id);
                    }
                }
                let w: Vec<RoutedWire> = (0..=lcg(&mut st, 3))
                    .map(|_| random_wire(&mut st))
                    .collect();
                let v: Vec<RoutedVia> = (0..lcg(&mut st, 2)).map(|_| random_via(&mut st)).collect();
                fresh.push((net, w, v));
                plans.push(vec![p]);
            }
            rip_edit(
                &kit,
                &input,
                &mut engine,
                &mut store,
                (&mut wire_dbu, &mut n_vias),
                (&mut changed, &mut dirty),
                &mut plans,
                &|_, _, _| true,
            );
            for (net, w, v) in &fresh {
                land(
                    &kit,
                    &input,
                    &mut engine,
                    (&mut store[..], &mut n_vias),
                    (*net, w, v),
                    &mut dirty,
                );
            }
            recheck(
                (&Phased(&live), &job),
                &engine,
                (&tiles, &index, reach),
                &mut dirty,
                (&mut by_tile, &mut cur),
            )
            .unwrap();
            for (t, tile) in tiles.iter().enumerate() {
                let full = engine.check_window(*tile).unwrap().violations;
                assert_eq!(
                    by_tile[t], full,
                    "seed {seed} eco {eco} round {round} tile {t}"
                );
            }
        }
    }

    #[test]
    fn the_lists_of_the_tiles_are_those_of_a_full_check_after_the_edits_of_a_route() {
        for seed in 0..150 {
            run(seed, false, 5);
        }
    }

    #[test]
    fn the_lists_of_the_tiles_are_those_of_a_full_check_after_the_edits_of_an_eco() {
        for seed in 1000..1150 {
            run(seed, true, 5);
        }
    }
}
