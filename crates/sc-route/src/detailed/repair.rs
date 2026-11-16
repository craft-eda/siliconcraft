//! The repair of the first pass: rip-up and reroute driven by the violations of `sc-drc`.
//!
//! The scheme is the search and repair of `TritonRoute` (A. B. Kahng, L. Wang, B. Xu, IEEE TCAD
//! 2021, doi 10.1109/TCAD.2020.3003234): square windows of `GCell`s whose offset moves
//! every iteration, and in each window with a violation the nets that own one are ripped up
//! inside it and routed again, with a price on the places of the violations. The history of
//! every violation stays on its place (the history term of `PathFinder`: L. `McMurchie`,
//! C. Ebeling, FPGA 1995, doi 10.1145/201310.201328, and of Dr. CU: G. Chen, C.-W. Pui, H. Li,
//! E. F. Y. Young, IEEE TCAD 2020, doi 10.1109/TCAD.2019.2927542, p. 8).
//!
//! **Iteration** `k` = 1, 2, ...:
//! 1. The windows are the squares of side `repair_window` `GCell`s of a grid shifted by
//!    `k - 1` steps of about half a side, so a violation at a window edge lies inside a window of
//!    a later iteration. A window holds the violations whose centre lies in it. A violation seen
//!    in `stuck` iterations in a row lifts its window to level 1: it grows by half a side on
//!    every side and rips also the nets with metal next to a violation, not only those that own
//!    one. Ripping every net of a window (`TritonRoute`'s mode for its first iterations) gave no
//!    window a better try on `ibex.minimal` ASAP7 at many times the work, so it is not a level.
//! 2. The windows are coloured as those of the first pass (two windows closer than the reach of
//!    a read and a write share no colour), greedily in key order. Per colour: the plans in
//!    parallel (what each ripped net loses inside the window and where its kept metal meets
//!    what it loses), one edit of the shapes for the colour (the windows in order), the routes in
//!    parallel, one edit for the colour again. A window reads the shapes of the engine, which do not change
//!    while its colour runs, and its own nets.
//! 3. A ripped net keeps its metal outside the window. Its terminals in the window are the
//!    points where kept metal or a pin meets the metal it loses; terminals that the kept metal
//!    joins already are one terminal with several points, so the window adds no loop. A window
//!    routes its nets (the queue starts in the order of the first pass: those with no pin in the
//!    window first, then by the half perimeter of the terminals, then net, after the distance to
//!    the nearest violation) on a graph of the tracks of their guides, each search inside the box of its terminals grown by `repair_margin` `GCell`s, with
//!    the prices of the first pass, the short and spacing prices growing by their own factors
//!    every iteration, and on every step and via site the largest price of the violations over
//!    it (by rule group, each with its start and growth) plus their history.
//! 4. A window works through a queue of its nets one at a time, after the clips of
//!    `TritonRoute-WXL` (Kahng, Wang, Xu, IEEE TCAD 2022, Alg. 11 and 12): a net is ripped up and
//!    routed again among the current metal of the others, and only the region around its old and
//!    new metal is checked, by an engine of the shapes around the window that stays for the
//!    window. The new metal stays when that region has no more violations than before; the
//!    violations of the new metal are markers for the later searches whether it stays or not.
//!    The other owners of the violations at the new metal go to the end of the queue, and the
//!    net itself when it owns one. A net is routed again at most `inner` times (`TritonRoute`
//!    TCAD 2021, p. 9: `maxIter` 4). The window keeps its result when it owns fewer violations
//!    than before, else its old metal. A net whose search fails keeps its old metal. Both checks
//!    count only the violations owned inside the window. Departures from the algorithms in the
//!    search phase: the metal of a rejected reroute is dropped (WXL keeps every reroute), a
//!    reroute that is no worse stays, the window ends with a full check, a net is ripped in one
//!    window per colour, and the markers do not decay.
//!
//!    **End game** (`endgame`, on by default). When the count stalls (`stalled` with
//!    `endgame_patience` and `endgame_fraction`, or a stop rule of the search fires) the
//!    iterations take the phase `Phase::clash`: the windows are clips of `endgame_window`
//!    `GCell`s centred on the clusters of violations (violations of one net in the same or
//!    neighbouring `GCell`s; a wider cluster is cut into parts that fit; parts whose clips overlap
//!    and still fit one clip join, so one clip serves one area). Every net with metal in a clip is
//!    a live member of its queue (the work of a clip is in proportion to the nets in it, and the
//!    clips are small); the access points of the pins in the clip are offered as in the search, so
//!    both pins of a clash are free. Only the owners of the violations of the clip and the nets
//!    with a shape on the layer of a violation within two widths of it start empty
//!    (`Member::empty`, `EMPTY_WIDTHS`): they have no metal in the marks or in the clip's checker
//!    until each is routed, their whole preferred access vias stay reserved in the marks, and the
//!    owners of the violations are routed first. The other members keep their metal (in the marks
//!    and in the checker) and are routed when a violation in the clip names them, as the owners
//!    are queued after a reroute. Every reroute stays up to `endgame_inner` tries per net (WXL
//!    Alg. 11) and the marker prices of the clip take the factor `marker_decay` after every
//!    reroute (WXL Alg. 12). The clip keeps the best state it passed, a candidate only when every
//!    member is in, and is written back when it has no more violations than it started with,
//!    counted over the clip grown by the gap between clips of one colour. The prices start again
//!    from their base in each end game; a marker costs four times the scheduled price of the
//!    shape it marks. The clips of a colour do not overlap and run in parallel.
//! 5. The regions of the check whose shapes changed are checked again; the others keep their
//!    violations. Every violation adds `history_step` to the history of its place.
//!
//! **Stop.** No violation left; `iterations` done; in the search `patience` iterations without a
//! better state, or the least count fell by less than `stall_fraction` of itself over the last
//! `patience` iterations (`stalled`). With the end game on, these rules and the switch rule only
//! change the phase (`next_step`, decided after each iteration); the end game stops when its
//! fewest violations fell by less than `endgame_fade` of themselves over `endgame_rounds`
//! iterations, or none of those was a new fewest, or it removed fewer violations per million search
//! pops than `endgame_floor` over its last two iterations (`removed_per_mpop`). The state with the fewest violations is kept and restored at the end.
//!
//! **Parallel.** Plans and routes per window of a colour, the check per region, the polygons of
//! an edit per run, the sorts (the changed violations, the markers) and the age and the price of
//! each violation. The step between two iterations costs in proportion to its own work: the
//! regions to check again come from a bin index of the regions queried by the dirty rectangles;
//! the violation list, the count per rule and the age of each violation change by the lists of
//! the regions checked again (one sort of that change and one block copy of the entries that
//! stay); the colouring bins only the blocks of a window; the nets a colour rips are flagged in
//! one array of the nets that is allocated once; the best state copies the nets whose metal
//! changed since it was last taken; the parts of a net that a plan joins are found on a grid of
//! the items of the net.
//! The markers and their index grow with the history: every place that ever held a violation
//! is a marker (its history price stays), so one merge of the new violations into the sorted
//! history and one sort of the index per iteration cost in proportion to the places seen so
//! far, at most the violations of all iterations. That is the output the windows read, it is
//! sorted in parallel, and it stays small against the routing work of the iteration.
//! The serial parts are the edits of the engine (in the shapes the iteration changes), the
//! take-out of the shapes of a ripped net from its list (a search per shape and one move of the
//! entries behind the first), the windows and the greedy colours (in the windows), the queue of
//! a window (inherently ordered: each net is routed among the results of the nets before it)
//! and the copy of the best state (in the nets changed). A plan walks the metal of its net once
//! per window that rips it, so that part grows with the size of a net and not the design.
//! The result does not depend on the thread count: a window reads the engine as its colour began
//! and the edits run in window order. Peak memory beyond the routes and the engine: the history,
//! the routes of the best state (changed nets copied again), and threads times the largest
//! window graph and window engine (an end-game clip adds one copy of its metal for its best
//! state; the clips of a colour are sorted by the terminals of their plans, costly first). The
//! window engine keeps the dead shapes of its edits: up to `inner` times 2 times the metal of the
//! plans of the window.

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

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_db::library::LayerKind;
use sc_drc::partition::{Partition, windows as check_tiles};
use sc_drc::{Class, Engine, Owner, Rule, Shape, Tech, Violation};
use sc_kernel::Job;
use std::sync::atomic::{AtomicBool, Ordering};

use super::counters::Counters;
use super::graph::{Kit, LayerUse, Marks, WindowGraph};
use super::prep::{NetGuide, Piece, Window as PrepWindow, cell_of, gap};
use super::window::{
    Context, Extra, FixedTerm, Own, PieceRoute, Prices, Router, Search, Term, WindowOut,
    fix_min_area, forbid_planar, force_point, grow_tree, grown, mark_engine, mark_route, moved,
    touches, use_cells, via_clean_in, via_pad, via_shapes as terminal_shapes,
};
use super::{DetailedInput, DetailedOptions, RoutedNet, RoutedVia, RoutedWire, Terminal};
use crate::access::Phased;

/// The most price of one step or via site, in cost units: what a `u32` price of a marker holds;
/// sums stay far below `u64::MAX`.
const PRICE_CAP: f64 = u32::MAX as f64;
/// The most levels of a stuck window.
const MAX_LEVEL: u32 = 1;

/// The groups of rule kinds, each with its own price schedule.
pub const GROUPS: [&str; 4] = ["short", "spacing", "end", "shape"];

/// The group of a rule kind: 0 shorts, 1 spacing between shapes, 2 the line-end and corner
/// rules, 3 the rules of one shape.
#[must_use]
pub fn group(r: Rule) -> usize {
    match r {
        Rule::Short | Rule::CutShort => 0,
        Rule::MetalSpacing | Rule::CutSpacing | Rule::CutClassSpacing | Rule::NsMetal => 1,
        Rule::EolSpacing | Rule::Lef58Eol | Rule::EolKeepOut | Rule::CornerSpacing => 2,
        _ => 3,
    }
}

/// The counts after one iteration (iteration 0 is the first pass).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepairIter {
    /// The iteration.
    pub iteration: u32,
    /// The violations per rule kind with any, in the order of [`Rule::ALL`].
    pub rules: Vec<(Rule, u64)>,
    /// All violations.
    pub violations: u64,
    /// The windows routed.
    pub windows: u64,
    /// Their colours.
    pub colours: u64,
    /// The windows above level 0.
    pub escalated: u64,
    /// The nets ripped up, counted per window.
    pub ripped: u64,
    /// The nets whose work a window that kept its old metal gave back (in the end game the nets
    /// the refused clips searched).
    pub refused_work: u64,
    /// The searches that found no path.
    pub failed_searches: u64,
    /// The end game: the clips that ran, that is the windows with a net to route.
    pub clips_run: u64,
    /// The windows that gave their old metal back: they did not own fewer violations after the
    /// queue.
    pub kept: u64,
    /// The most times one net was routed again in one window.
    pub most_tries: u32,
    /// The wire length of the routes, centre lines, in DBU.
    pub wire_dbu: u64,
    /// The vias of the routes; the access vias of the pins with a set of points are counted when
    /// the repair chooses the point again (`repair_access`), the others are left out.
    pub vias: u64,
    /// The pins the repair moved to another access point.
    pub moved: u64,
    /// The iteration ran the end game (clash clips) and not the search.
    pub clash: bool,

    /// End game: the violations the clips held after the first sweep of their queues, summed.
    pub clip_first: u64,
    /// End game: the nets that started empty, summed over the clips.
    pub clip_empty: u64,
    /// End game: the nets the clips searched.
    pub clip_searched: u64,
    /// End game: the nets that started with their metal and were searched because a violation
    /// named them.
    pub clip_named: u64,
}

/// Why the repair stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RepairStop {
    /// No repair ran (`iterations` is 0).
    #[default]
    Off,
    /// No violation left.
    Clean,
    /// `iterations` done.
    Iterations,
    /// `patience` iterations without a better state.
    Patience,
    /// The least count stalled.
    Stalled,
    /// The end game's count faded: no new fewest over `endgame_rounds` iterations, or a fall
    /// under `endgame_fade` over them.
    Faded,
    /// The end game removed fewer violations per million search pops than `endgame_floor` over
    /// its last two iterations.
    Rate,
}

impl RepairStop {
    /// The name of the rule, as the output and the note spell it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Clean => "clean",
            Self::Iterations => "iterations",
            Self::Patience => "patience",
            Self::Stalled => "stall",
            Self::Faded => "endgame_fade",
            Self::Rate => "rate",
        }
    }
}

/// The report of the repair.
#[derive(Clone, Debug, Default)]
pub struct RepairReport {
    /// Per iteration, the first pass first.
    pub iterations: Vec<RepairIter>,
    /// The iteration whose state is kept.
    pub best: u32,
    /// Why it stopped.
    pub stop: RepairStop,
    /// The states the searches of each iteration expanded, indexed like `iterations`, 0 for the
    /// first pass: the unit of work of the end-game stop.
    pub pops: Vec<u64>,
    /// The busy time of the windows of each iteration in nanoseconds, summed over the threads
    /// (the time inside the window routing; the serial phases are not in it), indexed like
    /// `iterations`. It comes from a clock, is only a metric and is no part of a result.
    pub busy_ns: Vec<u64>,
    /// The last iteration that ran.
    pub stop_iteration: u32,
    /// The fewest violations removed per million pops over the last two iterations at the stop;
    /// 0 when fewer than two iterations of the end game ran.
    pub stop_rate: f64,
    /// The counters of the search iterations.
    pub search: Counters,
    /// The counters of the end game.
    pub endgame: Counters,
    /// The resident set and its peak in KiB at the phase boundaries.
    pub rss: Vec<(&'static str, u64, u64)>,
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
    /// In an end-game clip the net starts empty: it owns a violation or has a shape on the layer
    /// of one within two widths of it. The others keep their metal until a violation names them.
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
    /// In an end-game clip: the net keeps its metal in the engine until a route of it is written
    /// back (it does not start empty), so its plan rips nothing up front.
    defer: bool,
    /// The engine shapes of the metal it loses (wires and the pieces of vias), sorted.
    lost: Vec<u32>,
}

/// A net with metal in a clip, before its plan is made: (net, owns a violation, starts empty). A
/// window where it owns a violation takes it first, then one where it starts empty.
type Wanted = (u32, bool, bool);

/// Keeps each net in one window of `plans` (window order) that rips it and drops its plan from the
/// others. The terminals of a plan are joined or not by the kept metal outside its window, which a
/// second window of the same colour may rip too; each then leaves the join to the other and the
/// net opens. A window where the net owns a violation wins over one where it starts empty, and
/// that over one where it only has metal, and among equals the first window from `start` on
/// (cyclic), so a net that one window cannot clear is not kept from the others in later
/// iterations. `claimed` is all false and is all false again on return.
fn one_window_per_net(plans: &mut [Vec<Wanted>], claimed: &mut [bool], start: usize) {
    let n = plans.len();
    if n == 0 {
        return;
    }
    let mut keep: Vec<Vec<bool>> = plans.iter().map(|ps| vec![false; ps.len()]).collect();
    for r in 0..3u8 {
        for step in 0..n {
            let wi = (start % n + step) % n;
            for (k, &(net, owns, empty)) in plans[wi].iter().enumerate() {
                let rank = if owns { 0 } else { u8::from(!empty) + 1 };
                if rank == r && !claimed[net as usize] {
                    claimed[net as usize] = true;
                    keep[wi][k] = true;
                }
            }
        }
    }
    for (ps, kp) in plans.iter_mut().zip(&keep) {
        let mut it = kp.iter();
        ps.retain(|_| *it.next().unwrap_or(&false));
    }
    for ps in plans.iter() {
        for p in ps {
            claimed[p.0 as usize] = false;
        }
    }
}

/// The nets a window rips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    /// The owners of its violations, and at level 1 the nets next to one.
    Owners,
    /// Every net with metal in the window.
    All,
}

/// Which reroute of a net a window keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Accept {
    /// One that leaves no more violations in the parts of its edit than the metal it replaces.
    NoWorse,
    /// Every one (`TritonRoute-WXL` Alg. 11); the window returns the best state it passed.
    KeepBest,
}

/// How the iterations of the repair work: chosen from the count trace by [`stalled`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Phase {
    /// The nets a window rips.
    pub scope: Scope,
    /// Which reroutes stay.
    pub accept: Accept,
    /// The side of a clip in `GCell`s (the search windows use `repair_window`).
    pub side: u32,
    /// Windows are centred on the clusters of violations, not on a shifted grid.
    pub centred: bool,
    /// The most times a net of a window is routed again.
    pub inner: u32,
    /// The factor of the marker prices of a window after every reroute (1 keeps them).
    pub decay: f64,
    /// The queue starts with the members flagged `Member::empty` out of the clip: they have no
    /// metal in the marks or the clip's checker until each is routed (only the preferred access
    /// via of each is reserved in the marks); the other members keep their metal and are routed
    /// when a violation names them. A state is a candidate for the clip's best only when every
    /// member is in.
    /// A marker costs a multiple of the scheduled shape price (`marker_at`).
    pub empty: bool,
    /// A clip with no more violations than it started with is written back too, and a state of
    /// the queue as good as the start can be its best, as in the reference (it writes a clip back
    /// unless it is worse); else only a clip with fewer.
    pub ties: bool,
}

impl Phase {
    /// The search: shifted windows, owners ripped, no worse reroutes stay.
    pub(super) fn search(o: &DetailedOptions) -> Phase {
        Phase {
            scope: Scope::Owners,
            accept: Accept::NoWorse,
            side: o.repair_window,
            centred: false,
            inner: o.inner,
            decay: 1.0,
            empty: false,
            ties: false,
        }
    }

    /// The end game: small clips on the clusters, every net with metal in a clip a member, every
    /// reroute kept, marker prices decaying.
    pub(super) fn clash(o: &DetailedOptions) -> Phase {
        Phase {
            scope: Scope::All,
            accept: Accept::KeepBest,
            side: o.endgame_window.clamp(1, o.repair_window.max(1)),
            centred: true,
            inner: o.endgame_inner,
            decay: o.marker_decay,
            empty: true,
            ties: true,
        }
    }
}

/// A window of an iteration.
#[derive(Clone, Debug)]
pub(super) struct RWin {
    pub(super) lo: (u16, u16),
    pub(super) hi: (u16, u16),
    pub(super) rect: Rect,
    pub(super) level: u32,
    pub(super) colour: u32,
    /// The violations it holds, by index into the current list.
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

/// The shapes of a via, in the order of its pieces.
fn via_shapes(input: &DetailedInput, v: &RoutedVia, id: u32, out: &mut Vec<Shape>) {
    for p in &input.vias[v.via as usize].pieces {
        out.push(Shape {
            layer: p.layer,
            owner: Owner::Net(id),
            rect: moved(p.rect, v.at),
            class: Class::Routed,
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
    if !meets(g, r) {
        return None;
    }
    let mut p = RipPlan {
        net,
        ..RipPlan::default()
    };
    // Points of kept metal on the window boundary: layer and point.
    let mut ends: Vec<(u8, Point)> = Vec::new();
    for &(w, id) in &g.wires {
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
        p.inside.push(RoutedWire {
            layer: w.layer,
            a: pt(i0),
            b: pt(i1),
        });
        if a0 < i0 {
            p.keep.push(RoutedWire {
                layer: w.layer,
                a: pt(a0),
                b: pt(i0),
            });
            ends.push((w.layer, pt(i0)));
        }
        if a1 > i1 {
            p.keep.push(RoutedWire {
                layer: w.layer,
                a: pt(i1),
                b: pt(a1),
            });
            ends.push((w.layer, pt(i1)));
        }
    }
    let inside = |q: Point| q.x >= r.lo.x && q.x <= r.hi.x && q.y >= r.lo.y && q.y <= r.hi.y;
    for &(v, id) in &g.vias {
        if inside(v.at) {
            p.remove_vias.push(id);
            p.inside_vias.push(v);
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
    let mut parent: Vec<u32> = (0..items.len() as u32).collect();
    fn find(p: &mut [u32], mut a: u32) -> u32 {
        while p[a as usize] != a {
            p[a as usize] = p[p[a as usize] as usize];
            a = p[a as usize];
        }
        a
    }
    let union = |p: &mut [u32], a: u32, b: u32| {
        let (a, b) = (find(p, a), find(p, b));
        if a != b {
            p[a.max(b) as usize] = a.min(b);
        }
    };
    for (a, b) in joins {
        union(&mut parent, a, b);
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
                    union(&mut parent, i, b.4);
                }
            }
        }
        s = e;
    }
    let mut metal: Vec<u32> = (0..t0).map(|k| find(&mut parent, k as u32)).collect();
    metal.sort_unstable();
    let roots: Vec<u32> = (t0..items.len())
        .map(|k| find(&mut parent, k as u32))
        .collect();
    let kept = roots
        .iter()
        .map(|r| metal.binary_search(r).is_ok())
        .collect();
    (roots, kept)
}

/// The windows of iteration `k` over the violations `viols`, with their levels, in key order.
fn windows_of(
    kit: &Kit<'_>,
    o: &DetailedOptions,
    k: u32,
    viols: &[Violation],
    levels: &[u32],
) -> Vec<RWin> {
    let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
    let side = o.repair_window.max(1) as usize;
    // A step of about half a side that is prime to it, so the offsets run through every value.
    let mut step = side.div_ceil(2).max(1);
    while side > 1 && gcd(step, side) != 1 {
        step += 1;
    }
    let off = ((k as usize).saturating_sub(1) * step) % side;
    let mut of: BTreeMap<(usize, usize), (u32, Vec<u32>)> = BTreeMap::new();
    for (i, v) in viols.iter().enumerate() {
        let cx = usize::from(cell_of(kit.xs, i32::midpoint(v.rect.lo.x, v.rect.hi.x)));
        let cy = usize::from(cell_of(kit.ys, i32::midpoint(v.rect.lo.y, v.rect.hi.y)));
        let e = of
            .entry(((cy + off) / side, (cx + off) / side))
            .or_insert((0, Vec::new()));
        e.0 = e.0.max(levels[i]);
        e.1.push(i as u32);
    }
    let mut out = Vec::with_capacity(of.len());
    for ((wy, wx), (level, list)) in of {
        let grow = level.min(1) as usize * side.div_ceil(2);
        let span = |w: usize, n: usize| {
            let a = (w * side).saturating_sub(off);
            let b = ((w + 1) * side).saturating_sub(off + 1).min(n - 1);
            (a.saturating_sub(grow), (b + grow).min(n - 1))
        };
        let (x0, x1) = span(wx, nx);
        let (y0, y1) = span(wy, ny);
        out.push(RWin {
            lo: (x0 as u16, y0 as u16),
            hi: (x1 as u16, y1 as u16),
            rect: Rect {
                lo: Point {
                    x: kit.xs[x0],
                    y: kit.ys[y0],
                },
                hi: Point {
                    x: kit.xs[x1 + 1],
                    y: kit.ys[y1 + 1],
                },
            },
            level,
            colour: 0,
            viols: list,
        });
    }
    out
}

/// The box of the `GCell`s of the violations `list`: lowest column, highest column, lowest row,
/// highest row.
fn bbox(cells: &[(usize, usize)], list: &[u32]) -> (usize, usize, usize, usize) {
    let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0, usize::MAX, 0);
    for &i in list {
        let (cx, cy) = cells[i as usize];
        x0 = x0.min(cx);
        x1 = x1.max(cx);
        y0 = y0.min(cy);
        y1 = y1.max(cy);
    }
    (x0, x1, y0, y1)
}

/// The clips of the end game over the violations `viols`: violations in one `GCell` or in
/// neighbouring ones that share a net owner form a cluster; a cluster wider than `phase.side` is
/// cut at the median of its longer side until the parts fit in `phase.side - 2` `GCell`s, and the
/// clip of a part is a square of `phase.side` `GCell`s round the centre of its box, so every part
/// has a `GCell` of clip on each side (unless the clip meets the die edge). Sorted by `GCell` row and column.
/// Serial in the violations, which are the work of the iteration.
fn clash_windows(kit: &Kit<'_>, phase: &Phase, viols: &[Violation]) -> Vec<RWin> {
    let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
    let cells: Vec<(usize, usize)> = viols
        .iter()
        .map(|v| {
            (
                usize::from(cell_of(kit.xs, i32::midpoint(v.rect.lo.x, v.rect.hi.x))),
                usize::from(cell_of(kit.ys, i32::midpoint(v.rect.lo.y, v.rect.hi.y))),
            )
        })
        .collect();
    let mut at: BTreeMap<(usize, usize), Vec<u32>> = BTreeMap::new();
    for (i, &c) in cells.iter().enumerate() {
        at.entry(c).or_default().push(i as u32);
    }
    let nets = |v: &Violation| -> Vec<u32> {
        v.owners
            .into_iter()
            .flatten()
            .filter_map(|o| if let Owner::Net(n) = o { Some(n) } else { None })
            .collect()
    };
    let mut parent: Vec<u32> = (0..viols.len() as u32).collect();
    fn find(p: &mut [u32], mut a: u32) -> u32 {
        while p[a as usize] != a {
            p[a as usize] = p[p[a as usize] as usize];
            a = p[a as usize];
        }
        a
    }
    for (i, &(cx, cy)) in cells.iter().enumerate() {
        let mine = nets(&viols[i]);
        for y in cy.saturating_sub(1)..=(cy + 1).min(ny - 1) {
            for x in cx.saturating_sub(1)..=(cx + 1).min(nx - 1) {
                for &j in at.get(&(x, y)).map_or(&[][..], Vec::as_slice) {
                    if (j as usize) <= i
                        || !nets(&viols[j as usize]).iter().any(|n| mine.contains(n))
                    {
                        continue;
                    }
                    let (a, b) = (find(&mut parent, i as u32), find(&mut parent, j));
                    // The lower index is the root, so a cluster is named by its first violation.
                    parent[a.max(b) as usize] = a.min(b);
                }
            }
        }
    }
    let mut clusters: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for i in 0..viols.len() as u32 {
        let r = find(&mut parent, i);
        clusters.entry(r).or_default().push(i);
    }
    let side = phase.side.max(1) as usize;
    // A part spans at most `join` GCells, so a clip of `side` keeps a GCell free on every side of
    // it (a single violation keeps more): the via sites, pins and rows a violation needs lie in
    // the clip. The reference merges markers up to 5 GCells and grows the box to 7; here the clip
    // size stays and the merge is smaller by the same two GCells.
    let join = side.saturating_sub(2).max(1);
    // A cluster wider than a clip is cut at the median of its longer side until every part fits,
    // so a clip has a bounded size and every violation lies in one.
    let mut parts: Vec<Vec<u32>> = Vec::with_capacity(clusters.len());
    let mut todo: Vec<Vec<u32>> = clusters.into_values().collect();
    todo.reverse();
    while let Some(mut list) = todo.pop() {
        let (x0, x1, y0, y1) = bbox(&cells, &list);
        let (wx, wy) = (x1 - x0 + 1, y1 - y0 + 1);
        if wx <= join && wy <= join {
            parts.push(list);
            continue;
        }
        if wx >= wy {
            list.sort_by_key(|&i| (cells[i as usize].0, i));
        } else {
            list.sort_by_key(|&i| (cells[i as usize].1, i));
        }
        let hi = list.split_off(list.len() / 2);
        todo.push(hi);
        todo.push(list);
    }
    let span = |lo: usize, hi: usize, n: usize| {
        let w = (hi - lo + 1).max(side).min(n);
        let mid = usize::midpoint(lo, hi);
        let a = mid.saturating_sub((w - 1) / 2).min(n - w);
        (a, a + w - 1)
    };
    // One clip per area: parts whose clips overlap join when their violations still fit one clip,
    // so no two clips of a round rip the same nets for the same area. The cells a clip covers
    // find the clips to join; every violation is in one part, so the work stays in the violations.
    let parts = {
        let mut groups: Vec<(Vec<u32>, Box4)> = Vec::new();
        let mut forward: Vec<usize> = Vec::new();
        let mut at_cell: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
        fn root(f: &[usize], mut g: usize) -> usize {
            while f[g] != g {
                g = f[g];
            }
            g
        }
        for list in parts {
            let mut bb = bbox(&cells, &list);
            let mut mine = list;
            let me = groups.len();
            groups.push((Vec::new(), bb));
            forward.push(me);
            let covered = |bb: Box4| {
                let ((x0, x1), (y0, y1)) = (span(bb.0, bb.1, nx), span(bb.2, bb.3, ny));
                (x0, x1, y0, y1)
            };
            let (x0, x1, y0, y1) = covered(bb);
            let mut near: Vec<usize> = Vec::new();
            for y in y0..=y1 {
                for x in x0..=x1 {
                    for &g in at_cell.get(&(x, y)).map_or(&[][..], Vec::as_slice) {
                        near.push(root(&forward, g));
                    }
                }
            }
            near.sort_unstable();
            near.dedup();
            for g in near {
                let (_, ob) = &groups[g];
                let joined = (
                    bb.0.min(ob.0),
                    bb.1.max(ob.1),
                    bb.2.min(ob.2),
                    bb.3.max(ob.3),
                );
                if joined.1 - joined.0 + 1 > join || joined.3 - joined.2 + 1 > join {
                    continue;
                }
                let (other, _) = std::mem::take(&mut groups[g]);
                mine.extend(other);
                bb = joined;
                forward[g] = me;
            }
            mine.sort_unstable();
            groups[me] = (mine, bb);
            let (x0, x1, y0, y1) = covered(bb);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    // A group that was refused keeps its cells: a later part still finds it.
                    at_cell.entry((x, y)).or_default().push(me);
                }
            }
        }
        groups
            .into_iter()
            .filter(|g| !g.0.is_empty())
            .map(|g| g.0)
            .collect::<Vec<_>>()
    };
    let mut out: Vec<RWin> = Vec::with_capacity(parts.len());
    for list in parts {
        let (x0, x1, y0, y1) = bbox(&cells, &list);
        let ((x0, x1), (y0, y1)) = (span(x0, x1, nx), span(y0, y1, ny));
        out.push(RWin {
            lo: (x0 as u16, y0 as u16),
            hi: (x1 as u16, y1 as u16),
            rect: Rect {
                lo: Point {
                    x: kit.xs[x0],
                    y: kit.ys[y0],
                },
                hi: Point {
                    x: kit.xs[x1 + 1],
                    y: kit.ys[y1 + 1],
                },
            },
            level: 0,
            colour: 0,
            viols: list,
        });
    }
    out.sort_by_key(|w| (w.lo.1, w.lo.0, w.viols[0]));
    out
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Colours `wins` greedily in their order: two windows closer than `g` (or overlapping) differ.
/// Returns the colours.
fn colour_windows(kit: &Kit<'_>, wins: &mut [RWin], g: i32) -> u32 {
    // Bins of `GCell` blocks; a window is listed in every bin its rectangle grown by `g` meets.
    let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
    let block = 8usize;
    let (bx, by) = (nx.div_ceil(block), ny.div_ceil(block));
    // Only the blocks that meet a window take space.
    let mut bins: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    let range = |r: Rect| {
        let x0 = usize::from(cell_of(kit.xs, r.lo.x - g)) / block;
        let x1 = (usize::from(cell_of(kit.xs, r.hi.x + g)) / block).min(bx - 1);
        let y0 = usize::from(cell_of(kit.ys, r.lo.y - g)) / block;
        let y1 = (usize::from(cell_of(kit.ys, r.hi.y + g)) / block).min(by - 1);
        (x0, x1, y0, y1)
    };
    let mut colours = 0u32;
    let mut taken: Vec<u32> = Vec::new();
    for k in 0..wins.len() {
        let w = wins[k].rect;
        let (x0, x1, y0, y1) = range(w);
        taken.clear();
        for y in y0..=y1 {
            for x in x0..=x1 {
                for &o in bins.get(&(y * bx + x)).map_or(&[][..], Vec::as_slice) {
                    let r = wins[o as usize].rect;
                    let dx = (r.lo.x - w.hi.x).max(w.lo.x - r.hi.x);
                    let dy = (r.lo.y - w.hi.y).max(w.lo.y - r.hi.y);
                    if dx < g && dy < g {
                        taken.push(wins[o as usize].colour);
                    }
                }
            }
        }
        taken.sort_unstable();
        taken.dedup();
        let mut c = 0;
        for &t in &taken {
            if t == c {
                c += 1;
            }
        }
        wins[k].colour = c;
        colours = colours.max(c + 1);
        for y in y0..=y1 {
            for x in x0..=x1 {
                bins.entry(y * bx + x).or_default().push(k as u32);
            }
        }
    }
    colours
}

/// Whether the count has stalled: `overflow` holds the count of each iteration, and the
/// least of them fell by less than `fraction` of the least of them `window` iterations ago, so a
/// rise after the best state does not count. False before `window` iterations. Exact on integers:
/// the fraction counts in millionths.
#[must_use]
fn stalled(overflow: &[i128], window: u32, fraction: f64) -> bool {
    let w = window as usize;
    if w == 0 || overflow.len() <= w {
        return false;
    }
    let least = |t: &[i128]| t.iter().copied().min().unwrap_or(0);
    let (before, now) = (least(&overflow[..overflow.len() - w]), least(overflow));
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a knob of at most 1, rounded"
    )]
    let f = i128::from((fraction * 1e6).round_ties_even() as i64);
    (before - now) * 1_000_000 < f * before
}

/// Whether the repair switches to the end game now: it is on, the search still runs and its count
/// has stalled over the trace of the search (`totals` from `phase_at`).
fn switches(o: &DetailedOptions, phase: &Phase, totals: &[i128], phase_at: usize) -> bool {
    o.endgame
        && phase.scope == Scope::Owners
        && stalled(&totals[phase_at..], o.endgame_patience, o.endgame_fraction)
}

/// The fewest violations removed per million pops over the last two iterations of the phase
/// that began at `phase_at`: the fall of the fewest count over them, over the states the
/// searches of both expanded (`pops` is indexed by iteration like `totals`). A count of work,
/// so the same at any thread count and on any host. The state at `phase_at` (the last of the
/// search) is no part of the phase's own count: the end game starts from prices reset to
/// their base and may rise first. `None` before the phase has a state of its own before the
/// last two iterations, when they expanded no state, and when they removed nothing: a
/// stretch without gain is the fade rule's.
fn removed_per_mpop(totals: &[i128], pops: &[u64], phase_at: usize) -> Option<f64> {
    let n = totals.len();
    if n < phase_at + 4 || pops.len() != n {
        return None;
    }
    let work: u64 = pops[n - 2..].iter().sum();
    if work == 0 {
        return None;
    }
    let least = |t: &[i128]| t[phase_at + 1..].iter().copied().min().unwrap_or(0);
    let removed = least(&totals[..n - 2]) - least(totals);
    if removed <= 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss, reason = "a rate for a comparison")]
    Some(removed as f64 / (work as f64 * 1e-6))
}

/// What the repair does after an iteration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// Another iteration in the same phase.
    Go,
    /// Another iteration, in the end game from now on.
    Switch,
    /// The repair ends.
    Stop(RepairStop),
}

/// The decision after iteration `k` (`totals` holds the counts up to it, `phase_at` the place in
/// it where the phase began, `best_k` the iteration of the fewest violations and `phase_k` the
/// iteration the phase began after). In the search the first stall (of the switch or of the stop
/// rules) switches to the end game when it is on, and ends the repair when it is off. The end
/// game ends when its count faded: the fewest violations fell by less than `endgame_fade` of
/// themselves over `endgame_rounds` iterations, or none was a new fewest over that many, or it
/// removed fewer violations per million pops (`pops`, the states expanded per iteration) than
/// `endgame_floor` over its last two iterations.
#[allow(
    clippy::too_many_arguments,
    reason = "the count and work traces and the iteration marks of one decision"
)]
fn next_step(
    o: &DetailedOptions,
    phase: &Phase,
    totals: &[i128],
    pops: &[u64],
    phase_at: usize,
    best_k: u32,
    phase_k: u32,
    k: u32,
) -> Next {
    if phase.scope == Scope::Owners {
        let by_patience = k - best_k.max(phase_k) >= o.patience.max(1);
        let by_stall = stalled(&totals[phase_at..], o.patience, o.stall_fraction);
        if switches(o, phase, totals, phase_at) || (o.endgame && (by_patience || by_stall)) {
            return Next::Switch;
        }
        if by_patience {
            return Next::Stop(RepairStop::Patience);
        }
        if by_stall {
            return Next::Stop(RepairStop::Stalled);
        }
        return Next::Go;
    }
    let rounds = o.endgame_rounds.max(1);
    if o.endgame_floor > 0.0
        && removed_per_mpop(totals, pops, phase_at).is_some_and(|r| r < o.endgame_floor)
    {
        return Next::Stop(RepairStop::Rate);
    }
    // The end game starts from the last state of the search, which can lie above the best the
    // search saw: only its own states count for its stop.
    if k - phase_best(totals, phase_at) >= rounds
        || stalled(&totals[phase_at..], rounds, o.endgame_fade)
    {
        return Next::Stop(RepairStop::Faded);
    }
    Next::Go
}

/// A box of `GCell`s: first and last column, first and last row.
type Box4 = (usize, usize, usize, usize);

/// The iteration of the fewest violations of the phase that began at `phase_at` (the first of
/// equal counts); `totals` is indexed by iteration. States before the phase never count.
fn phase_best(totals: &[i128], phase_at: usize) -> u32 {
    let mut best = phase_at;
    for i in phase_at..totals.len() {
        if totals[i] < totals[best] {
            best = i;
        }
    }
    best as u32
}

/// The price of group `g` in iteration `k`: `start * growth^(k - 1)` pitches, in cost units.
fn scheduled(start: u32, growth: f64, k: u32) -> u64 {
    let v = f64::from(start) * 16.0 * libm::pow(growth, f64::from(k.saturating_sub(1)));
    v.clamp(0.0, PRICE_CAP).round_ties_even() as u64
}

/// The prices of the searches of iteration `k`.
fn prices_at(o: &DetailedOptions, k: u32, endgame: bool) -> Prices {
    let mut p = Prices::of(o);
    p.short = scheduled(o.short_cost, o.growth[0], k);
    p.space = scheduled(o.spacing_cost, o.growth[1], k);
    p.hop = Prices::hop_of(p.space);
    if endgame {
        p.gap = scheduled(o.gap_cost, o.growth[1], k);
        // One cost for the routed shapes of the clip, whatever the kind of the conflict
        // (`ggDRCCost_`), so a path may short a net that is routed again on demand instead of
        // staying at a marker; a shape that is no net (obstruction, blockage, a pin no net owns) costs
        // `endgame_fixed` times that (`ggFixedShapeCost_`).
        p.short = p.space;
        p.fixed = u64::from(o.endgame_fixed);
    }
    p
}

/// The times the marker price of an end-game clip is the price of the shape it marks: the
/// marker cost of the reference detailed router is four times its shape cost in the rounds that
/// start from base prices (32 against 8).
const MARKER_TIMES: u32 = 4;

/// The price of a marker of group `gi` in iteration `k`: the start price of the group, grown by
/// its factor, in the search; `MARKER_TIMES` the scheduled price of the shape it marks in an end
/// game (a short, a spacing, the line-end groups at the spacing price and its factor, the
/// one-shape group at the minimum-area price, which the search keeps flat, so that group grows
/// by its own factor).
fn marker_at(o: &DetailedOptions, phase: &Phase, gi: usize, k: u32) -> u64 {
    if !phase.empty {
        return scheduled(o.marker[gi], o.growth[gi], k);
    }
    let (shape, growth) = match gi {
        0 => (o.short_cost, o.growth[0]),
        1 | 2 => (o.spacing_cost, o.growth[1]),
        _ => (o.min_area_cost, o.growth[3]),
    };
    scheduled(shape.saturating_mul(MARKER_TIMES), growth, k)
}

/// A marker: library layer, rectangle and price in cost units.
pub(super) type Marker = (u16, Rect, u64);

/// The markers of `wins`' windows from the merged list, binned by `GCell`: only the `GCell`s
/// that hold a marker take space.
struct MarkerIndex {
    markers: Vec<Marker>,
    /// (`GCell` number, marker), sorted.
    cells: Vec<(u64, u32)>,
}

impl MarkerIndex {
    fn new(kit: &Kit<'_>, markers: Vec<Marker>) -> MarkerIndex {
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
        sc_kernel::sort_by_key(&mut pairs, |p| *p);
        MarkerIndex {
            markers,
            cells: pairs,
        }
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

/// Raises to `price` every via site of grid `l` whose rectangle `pad` (about the site) meets `r`.
fn add_sites(
    g: &WindowGraph,
    l: usize,
    horizontal: bool,
    pad: Rect,
    r: Rect,
    price: u64,
    out: &mut [u32],
) {
    let grid = &g.grids[l];
    let (x0, x1) = (r.lo.x - pad.hi.x, r.hi.x - pad.lo.x);
    let (y0, y1) = (r.lo.y - pad.hi.y, r.hi.y - pad.lo.y);
    let (a0, a1, b0, b1) = if horizontal {
        (y0, y1, x0, x1)
    } else {
        (x0, x1, y0, y1)
    };
    let i0 = grid.lines.partition_point(|&t| t < a0);
    let i1 = grid.lines.partition_point(|&t| t <= a1);
    let c0 = grid.coords.partition_point(|&v| v < b0);
    let c1 = grid.coords.partition_point(|&v| v <= b1);
    for i in i0..i1 {
        for c in c0..c1 {
            let n = grid.node(i as u32, c as u32) as usize;
            out[n] = out[n].max(price.min(u64::from(u32::MAX)) as u32);
        }
    }
}

/// The marker prices of a window graph: per step and via site the largest price of the markers it
/// meets, so a crowd of violations costs as one (the marker cost of `TritonRoute` is an indicator
/// in IEEE TCAD 2021).
fn extra_of(kit: &Kit<'_>, g: &WindowGraph, markers: &[Marker]) -> Extra {
    let nodes = g.n_nodes as usize;
    let mut e = Extra {
        wire: vec![0; nodes],
        via: vec![0; nodes],
        across: g.marks.ww.iter().map(|m| vec![0; m.short.len()]).collect(),
    };
    fill_extra(kit, g, markers, &mut e);
    e
}

/// Raises the prices of `e` to those of the markers where they are higher.
fn fill_extra(kit: &Kit<'_>, g: &WindowGraph, markers: &[Marker], e: &mut Extra) {
    for &(lib, r, price) in markers {
        for (l, info) in kit.layers.iter().enumerate() {
            if info.lib == lib {
                // Wire steps whose metal meets the marker.
                let grid = &g.grids[l];
                let hw = info.width / 2;
                let (a0, a1, b0, b1) = if info.horizontal {
                    (r.lo.y, r.hi.y, r.lo.x, r.hi.x)
                } else {
                    (r.lo.x, r.hi.x, r.lo.y, r.hi.y)
                };
                let nc = grid.coords.len();
                if nc >= 2 {
                    let i0 = grid.lines.partition_point(|&t| t + hw < a0);
                    let i1 = grid.lines.partition_point(|&t| t - hw <= a1);
                    // Steps c..c+1 with coords[c] - hw <= b1 and coords[c + 1] + hw >= b0.
                    let c0 = grid
                        .coords
                        .partition_point(|&v| v + hw < b0)
                        .saturating_sub(1);
                    let c1 = grid.coords.partition_point(|&v| v - hw <= b1).min(nc - 1);
                    for i in i0..i1 {
                        for c in c0..c1 {
                            let n = grid.node(i as u32, c as u32) as usize;
                            e.wire[n] = e.wire[n].max(price.min(u64::from(u32::MAX)) as u32);
                        }
                    }
                }
                // Wrong-way steps whose metal meets the marker.
                if let Some(across) = e.across.get_mut(l) {
                    let p = price.min(u64::from(u32::MAX)) as u32;
                    g.ww_sites_near(kit, l, (a0, a1, b0, b1), 0, |_, _, site| {
                        across[site] = across[site].max(p);
                    });
                }
                if let Some(p) = kit.pairs.get(l) {
                    add_sites(g, l, info.horizontal, p.bottom, r, price, &mut e.via);
                }
                if l > 0 {
                    let below = &kit.layers[l - 1];
                    add_sites(
                        g,
                        l - 1,
                        below.horizontal,
                        kit.pairs[l - 1].top,
                        r,
                        price,
                        &mut e.via,
                    );
                }
            }
            if let Some(p) = kit.pairs.get(l)
                && p.cut_lib == lib
            {
                add_sites(g, l, info.horizontal, p.cut, r, price, &mut e.via);
            }
        }
    }
}

/// What the routing of one window gives per plan: the new wires and vias and the points the pins
/// with a set are at, or `None` to keep the old metal.
pub(super) type Routed = Option<(Vec<RoutedWire>, Vec<RoutedVia>, Vec<(u32, Terminal)>)>;

/// What a window gives: the routes, the searches, whether it kept the old metal, the failed
/// searches and the most times one net was routed.
pub(super) type Window = (Vec<Routed>, u64, bool, u64, u32, ClipStat);

/// What an end-game clip did, for the report: the violations it held after the first sweep of its
/// queue (the members that start empty routed once), the nets it started empty, the nets it
/// searched and the nets that kept their metal at the start and were searched because a violation
/// named them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ClipStat {
    pub first: u64,
    pub empty: u64,
    pub searched: u64,
    pub named: u64,
    /// The counters of the window (set by `route_plans`).
    pub ctr: Option<Box<Counters>>,
    /// What the window saw: its area, the metal of every net in reach, the metal of its own
    /// nets (set by `route_plans`, for the count of windows refused again unchanged).
    pub sig: u64,
}

/// The counters of an end-game clip (none for the search).
fn clip_stat(phase: &Phase, members: &[Member<'_>], tries: &[u32], first: usize) -> ClipStat {
    if !phase.empty {
        return ClipStat::default();
    }
    ClipStat {
        first: first as u64,
        empty: members.iter().filter(|m| m.empty).count() as u64,
        searched: tries.iter().filter(|&&t| t > 0).count() as u64,
        named: members
            .iter()
            .zip(tries)
            .filter(|(m, t)| !m.empty && **t > 0)
            .count() as u64,
        ..ClipStat::default()
    }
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

/// Test switch: one engine edit per window instead of one per colour, to compare the two. A
/// process-wide value; a test that sets it must run alone in its process.
#[doc(hidden)]
pub static EDIT_PER_WINDOW: AtomicBool = AtomicBool::new(false);

/// A part of a check: a region and the one layer checked in it.
type Part = (Rect, u16);

/// The layers an edit of shapes on layer `l` can change violations on: the layer itself, the
/// metals next to a cut layer and the cut layers next to a metal (as the checker pairs them,
/// [`sc_drc::Tech::cut_neighbours`]).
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
    out
}

/// The parts to check around the shapes `shapes`: per layer an edit of them can change
/// ([`layers_of`]) the regions of the shapes ([`regions_of`], grown by the halo of that layer),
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
        let m = tech.halo(usize::from(l)).max(1);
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

/// Whether a clip is written back: with fewer violations than it started with, or, with `ties`,
/// with no more.
fn written_back(after: usize, before: usize, ties: bool) -> bool {
    after < before || (ties && after == before)
}

/// What [`try_edit`] did.
struct Tried {
    /// The violations owned inside the window in the parts of the edit, after it.
    now: Vec<Violation>,
    /// True when the new shapes stayed.
    kept: bool,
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
    let (new_ids, area) = edit_with_parts(local, mine, news, floor, win);
    if !compact(local) {
        return None;
    }
    // The violations the window held in these parts, and as it counts them now.
    let was = viol.iter().filter(|v| in_parts(&area, v)).count();
    let now = now_in(local, &area, win);
    if keep_all || now.len() <= was {
        viol.retain(|v| !in_parts(&area, v));
        viol.extend(now.iter().copied());
        *mine = new_ids;
        return Some(Tried { now, kept: true });
    }
    let (back, _, _) = local.edit(&new_ids, old);
    *mine = back;
    compact(local).then_some(Tried { now, kept: false })
}

/// Raises `extra` by the markers `ms`, as `extra_of` does for a list.
fn mark_more(kit: &Kit<'_>, g: &WindowGraph, extra: &mut Extra, ms: &[Marker]) {
    fill_extra(kit, g, ms, extra);
}

/// Routes the plans of a window one net at a time and keeps the result when the window has fewer
/// violations owned inside it than before, or the old metal of every plan when it has not.
///
/// This is the per-net queue of `TritonRoute-WXL` (A. B. Kahng, L. Wang, B. Xu, IEEE TCAD 2022,
/// Alg. 11 and 12): the window starts with its plans in a queue, ordered by the distance of their
/// metal to the nearest violation (`TritonRoute`, IEEE TCAD 2021, Sec. V-C), then in the order of
/// the first pass. A net taken from the queue is ripped up and routed again among the current
/// metal of the other plans of the window, and only the region around its old and new metal is
/// checked, by one engine of the shapes around the window that stays for the window. The new
/// route stays when that region has no more violations than before, otherwise the old metal goes
/// back. The other owners of the violations at the new metal, the aggressors, go to the end of
/// the queue, and so does the net itself when it owns one; those violations are more markers for
/// the later searches of the window. A net is routed again at most `inner` times (`TritonRoute`:
/// 4 per outer iteration).
///
/// Serial inside the window: the queue is ordered by its own results. The windows of a colour run
/// in parallel and read the same engine, so the result is the same at any thread count. Memory,
/// once per running window: the window graph, two copies of its marks, the search memory, the
/// engine of the shapes around the window and the metal of its plans, and the dead shapes of its
/// edits (each try adds the new metal and, when it is rejected, the old metal again: up to
/// `inner` times 2 times the metal of the plans).
///
/// Returns per plan the new metal (`None` keeps the old one), the searches, whether the window
/// kept the old metal of all plans and the plans whose search found no path.
#[allow(clippy::too_many_arguments, reason = "the inputs of one window")]
fn route_plans(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &Pins<'_>,
    guides: &[NetGuide],
    o: &DetailedOptions,
    prices: Prices,
    engine: &Engine,
    w: &RWin,
    plans: &[RipPlan],
    markers: &[Marker],
    k: u32,
    phase: &Phase,
) -> Window {
    if plans.is_empty() {
        return route_plans_in(
            kit,
            input,
            pins,
            guides,
            o,
            prices,
            engine,
            w,
            plans,
            markers,
            k,
            phase,
            &mut Probe::default(),
        );
    }
    #[allow(
        clippy::disallowed_methods,
        reason = "the busy time of a window goes to a metric and never to a result"
    )]
    let t0 = std::time::Instant::now();
    let mut probe = Probe::default();
    let mut out = route_plans_in(
        kit, input, pins, guides, o, prices, engine, w, plans, markers, k, phase, &mut probe,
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
}

/// What a window saw: its area, the shapes around it (the sum of their hashes, so the order does
/// not matter) and the metal and terminals of its own nets.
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
    o: &DetailedOptions,
    prices: Prices,
    engine: &Engine,
    w: &RWin,
    plans: &[RipPlan],
    markers: &[Marker],
    k: u32,
    phase: &Phase,
    probe: &mut Probe,
) -> Window {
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
    // The graph over the tracks of the guides of the plans.
    let mut uses: Vec<LayerUse> = kit
        .layers
        .iter()
        .map(|i| LayerUse {
            used: vec![false; if i.horizontal { size.1 } else { size.0 }],
            forced: Vec::new(),
            coords: Vec::new(),
        })
        .collect();
    for p in plans {
        use_cells(
            kit,
            &mut uses,
            w.lo,
            w.hi,
            &guides[p.net as usize].cells,
            o.margin as usize,
        );
    }
    // The other points of the pins that may move: those inside the window, per plan and terminal.
    let sets: Vec<Vec<Vec<Terminal>>> = plans.iter().map(|p| offered(pins, w.rect, p)).collect();
    for (p, set) in plans.iter().zip(&sets) {
        for (k, &(l, at, pin)) in p.terms.iter().enumerate() {
            force_point(kit, &mut uses, usize::from(l), at);
            if pin.is_some() {
                // Every other point of the pin is a grid line of its own, as in the first pass.
                for a in &set[k] {
                    force_point(kit, &mut uses, usize::from(a.layer), a.at);
                }
            }
        }
    }
    let mut graph = WindowGraph::build(kit, w.rect, w.lo, size, &uses);
    if graph.too_large {
        // The old metal stays and every plan counts as failed in the iteration (`RTE0040` is
        // raised by the first pass; the repair windows are cut to `repair_window` GCells).
        return (none, 0, false, plans.len() as u64, 0, ClipStat::default());
    }
    drop(uses);
    let (track, offs) = graph.node_split();
    probe.ctr.graph(
        u64::from(graph.n_nodes),
        track,
        offs,
        u64::from(graph.n_states),
    );
    let mut terms: Vec<Vec<Term>> = Vec::with_capacity(plans.len());
    for (p, set) in plans.iter().zip(&sets) {
        let now = pins.terminals(p.net);
        // One terminal per part of the kept metal: any of its points reaches it. A part of one
        // point keeps its pad; a part of several reaches the window through kept metal.
        let mut v: Vec<Term> = Vec::new();
        let mut of: Vec<u32> = Vec::new();
        for (k, &(l, at, pin)) in p.terms.iter().enumerate() {
            let at_node = graph.terminal(kit, usize::from(l), at, input.nets[p.net as usize].id);
            if let Some(pin) = pin {
                forbid_planar(&mut graph, kit, &now[pin as usize]);
            }
            let on_pad = pin.is_some_and(|k| now[k as usize].via.is_some());
            if let Some(i) = of.iter().position(|&x| x == p.groups[k]) {
                v[i].pad = false;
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
                    pad: on_pad,
                    free: None,
                    price: vec![0],
                    ..Term::default()
                };
                // A pin alone in its part, with other points in the window: the route ends at the
                // best of them (the point it is at is the one of index 0).
                if let (Some(n0), Some(pin)) = (at_node, pin)
                    && !set[k].is_empty()
                {
                    let cur = now[pin as usize];
                    let (mut nodes, mut price) = (vec![n0], vec![0u32]);
                    let (mut idx, mut pads, mut pts) =
                        (vec![0u16], vec![cur.via.is_some()], vec![cur]);
                    for (a, alt) in set[k].iter().enumerate() {
                        let Some(n) = graph.grid_node(kit, usize::from(alt.layer), alt.at) else {
                            continue;
                        };
                        if nodes.contains(&n) {
                            continue;
                        }
                        forbid_planar(&mut graph, kit, alt);
                        nodes.push(n);
                        price.push(prices.access as u32);
                        idx.push(a as u16 + 1);
                        pads.push(alt.via.is_some());
                        pts.push(*alt);
                    }
                    if nodes.len() > 1 {
                        term.pin = Some(pin);
                        term.nodes = nodes;
                        term.price = price;
                        term.idx = idx;
                        term.pads = pads;
                        term.marked = pts
                            .iter()
                            .map(|t| marked_at(input, markers, input.nets[p.net as usize].id, t))
                            .collect();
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
    // The shapes around the window. In an end-game clip the metal of the members that keep it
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
    for l in 0..engine.tech.layers.len() {
        for id in engine.shapes_in(l as u16, q) {
            if skip.binary_search(&id).is_err() {
                context.push(engine.shapes[id as usize]);
            }
        }
    }
    for p in plans.iter().filter(|p| p.defer) {
        let id = input.nets[p.net as usize].id;
        context.extend(p.keep.iter().map(|w| wire_shape(kit, w, id)));
    }
    probe.sig = signature(w, &context, plans);
    // In an end-game clip the nets that are no member cannot be routed again there: their metal
    // is held, at the routed price, and no violation names it.
    let movable: Vec<u32> = {
        let mut v: Vec<u32> = plans
            .iter()
            .map(|p| input.nets[p.net as usize].id)
            .collect();
        v.sort_unstable();
        v
    };
    let marked = grown(w.rect, kit.tech.max_halo());
    if skip.is_empty() {
        mark_engine(
            &mut graph,
            kit,
            engine,
            marked,
            phase.empty.then_some(&movable[..]),
        );
    } else {
        let Ok((own, _)) = Engine::build_in(
            engine.tech.clone(),
            context.clone(),
            engine.scope,
            Some(marked),
        ) else {
            return (none, 0, false, plans.len() as u64, 0, ClipStat::default());
        };
        mark_engine(&mut graph, kit, &own, marked, Some(&movable));
    }
    let nodes = graph.n_nodes as usize;
    let states = graph.n_states as usize;
    let mut search = Search::new(nodes, states, nl, size, 0);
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
        .map(|(p, terms)| {
            // The box of the terminals grown by `repair_margin` GCells and the level, inside the
            // window.
            let (mut lo, mut hi) = ((u16::MAX, u16::MAX), (0u16, 0u16));
            for &(_, at, _) in &p.terms {
                let (cx, cy) = (cell_of(kit.xs, at.x), cell_of(kit.ys, at.y));
                lo = (lo.0.min(cx), lo.1.min(cy));
                hi = (hi.0.max(cx), hi.1.max(cy));
            }
            if p.terms.is_empty() {
                // Only an access via of the net lies in the window: nothing is searched.
                (lo, hi) = (w.lo, w.lo);
            }
            Member {
                net: p.net,
                cells: &guides[p.net as usize].cells,
                terms,
                points: p.terms.clone(),
                wires: p.inside.clone(),
                vias: p.inside_vias.clone(),
                access: p.access.clone(),
                lo,
                hi,
                margin: (o.repair_margin + w.level) as u16,
                empty: phase.empty && p.empty,
            }
        })
        .collect();
    let live = vec![true; members.len()];
    let out = run_queue(
        kit,
        input,
        o,
        w,
        &mut router,
        &mut search,
        &members,
        &live,
        (engine.tech.clone(), engine.scope, context),
        &base,
        markers,
        k,
        true,
        phase.inner.max(1),
        phase,
        grown(w.rect, gap(kit)),
    );
    let mut ctr = std::mem::take(&mut search.ctr);
    ctr.marks_bytes.add(router.graph.marks.bytes());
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

/// The most the markers of a window price over the shapes of the access via of `t` (net `id`):
/// the pad and cut pieces of the via itself at its point, so a violation at a pad prices its own
/// point whatever the point's node (an off-grid point has none of the marks of the graph).
fn marked_at(input: &DetailedInput, markers: &[Marker], id: u32, t: &Terminal) -> u32 {
    if markers.is_empty() {
        return 0;
    }
    let mut most = 0u64;
    for sh in terminal_shapes(input, id, t) {
        for &(layer, r, price) in markers {
            if layer == sh.layer && touches(sh.rect, r) {
                most = most.max(price);
            }
        }
    }
    most.min(u64::from(u32::MAX)) as u32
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
    /// The box of `GCell`s a search of it starts from: the lowest column and row.
    pub lo: (u16, u16),
    /// The highest column and row.
    pub hi: (u16, u16),
    /// The `GCell`s a search may go beyond that box, inside the window.
    pub margin: u16,
    /// With an empty-start phase: the net starts out of the clip (see `Phase::empty`); else it is
    /// in from the start and is routed when a violation names it. Only a live member can be empty.
    pub empty: bool,
}

/// The metal, the points and the changed flags of the members of a window at one moment.
type Snap = (
    Vec<(Vec<RoutedWire>, Vec<RoutedVia>)>,
    Vec<Vec<(u32, Terminal)>>,
    Vec<bool>,
);

/// The state with the fewest violations a keep-every window passed: the start counts, so a state
/// is only kept when it is below it (or as good, with `ties`).
struct Best<T> {
    /// A state as good as the fewest is taken too.
    ties: bool,
    /// The fewest violations seen.
    count: usize,
    /// The state at that count; `None` while the start is the best.
    snap: Option<T>,
}

impl<T> Best<T> {
    fn new(start: usize, ties: bool) -> Best<T> {
        Best {
            ties,
            count: start,
            snap: None,
        }
    }

    /// Takes the state `make` builds when `count` is below the fewest so far, or equal to it with
    /// `ties`.
    fn offer(&mut self, count: usize, make: impl FnOnce() -> T) {
        if count < self.count || (self.ties && count == self.count) {
            self.count = count;
            self.snap = Some(make());
        }
    }
}

/// Multiplies the marker prices of `e` by `f` (1 or more keeps them), rounding half to even.
fn decay(e: &mut Extra, f: f64) {
    if f >= 1.0 {
        return;
    }
    let scale = |v: &mut u32| *v = (f64::from(*v) * f).round_ties_even() as u32;
    e.wire.iter_mut().for_each(scale);
    e.via.iter_mut().for_each(scale);
    e.across.iter_mut().flatten().for_each(scale);
}

/// Marks the pads of the access vias `access` (pin, terminal) of net `me` inside `near` as its
/// metal, so a step or via beside its own pad that leaves a notch under the spacing is priced as
/// it is in the first pass, where the preferred via of every pin is in the store. The price of
/// another point of a pin leaves its own pad out (`pad_marks`).
pub(super) fn mark_own_pads(
    graph: &mut crate::detailed::graph::WindowGraph,
    kit: &Kit<'_>,
    input: &DetailedInput,
    me: u32,
    near: Rect,
    access: &[(u32, Terminal)],
) {
    for (_, t) in access {
        if let Some(v) = t.via
            && let Some(r) = via_pad(input, v, kit.layers[usize::from(t.layer)].lib, t.at)
            && touches(near, r)
        {
            graph.mark_metal(kit, usize::from(t.layer), r, me);
        }
    }
}

/// Marks the metal of the members other than `i` inside `near`: a routed member as its wires,
/// vias and the pads of its access vias, a member that is not routed yet (an empty start) only by
/// the access via of each of its pins where the pin is now (both pads and the cut), which stays
/// reserved. `ids` holds the owner of each member.
#[allow(clippy::too_many_arguments, reason = "the state of one queue")]
fn mark_others(
    router: &mut Router<'_>,
    ids: &[u32],
    current: &[(Vec<RoutedWire>, Vec<RoutedVia>)],
    access: &[Vec<(u32, Terminal)>],
    placed: &[bool],
    i: usize,
    near: Rect,
) {
    let (kit, input) = (router.kit, router.input);
    let pad = |router: &mut Router<'_>, t: &Terminal, owner: u32| {
        if let Some(v) = t.via
            && let Some(r) = via_pad(input, v, kit.layers[usize::from(t.layer)].lib, t.at)
            && touches(near, r)
        {
            router.graph.mark_metal(kit, usize::from(t.layer), r, owner);
        }
    };
    for (j, (wires, vias)) in current.iter().enumerate() {
        if j == i {
            continue;
        }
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
            continue;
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
}

/// The members whose metal is an obstacle of the others at the start of a queue: all, but the
/// ones that start empty, which have none until each is routed.
fn initial_placed(empty: &[bool], live: &[bool]) -> Vec<bool> {
    empty.iter().zip(live).map(|(&e, &l)| !(e && l)).collect()
}

/// The per-net queue of a window; see [`route_plans`]. `members` are the nets with metal in the
/// window, `live` says which of them a search may route again, `context` the shapes around the
/// window (the engine holds the metal of the members besides), `markers` the places that cost
/// extra, `k` the iteration the marker prices come from. With `all` every live member starts in
/// the queue, else those that own a violation of the window. The graph of `router` holds the
/// marks of the context only (the marks of the members are added here). A member is routed at
/// most `limit` times (`limit` 0 routes none). Memory: the clone of `base` held by `router`, and
/// the engine of the context and the members' metal, with the dead shapes of the edits (at most
/// `limit` x 2 x the members' metal, since each try adds a new shape set and retires an old one).
/// The violations are counted over `area`, the clip grown by the gap between clips of one colour:
/// metal reaches past the clip's edge, and a clash with a shape just outside it is the clip's. The
/// grown areas of two clips of one colour may overlap in a strip; a clash there is counted by
/// both, which is harmless: each keeps or refuses its own clip by its own count.
#[allow(clippy::too_many_arguments, reason = "the inputs of one window")]
pub(super) fn run_queue(
    kit: &Kit<'_>,
    input: &DetailedInput,
    o: &DetailedOptions,
    w: &RWin,
    router: &mut Router<'_>,
    search: &mut Search,
    members: &[Member<'_>],
    live: &[bool],
    context: (std::sync::Arc<sc_drc::Tech>, sc_drc::Scope, Vec<Shape>),
    base: &Marks,
    markers: &[Marker],
    k: u32,
    all: bool,
    limit: u32,
    phase: &Phase,
    area: Rect,
) -> Window {
    let keep = phase.accept == Accept::KeepBest;
    // An empty start takes every try of a member (`keep`): the states between are tried in the
    // engine, not rolled back.
    debug_assert!(!phase.empty || keep, "an empty start keeps every reroute");
    let none: Vec<Routed> = vec![None; members.len()];
    let reach = gap(kit) + kit.tech.max_halo();
    let mut extra = extra_of(kit, &router.graph, markers);
    // The engine of the shapes around the window and the metal of the members inside it.
    let ids: Vec<u32> = members
        .iter()
        .map(|p| input.nets[p.net as usize].id)
        .collect();
    let (tech, scope, mut shapes) = context;
    let rules = Arc::clone(&tech);
    let mut mine: Vec<Vec<u32>> = Vec::with_capacity(members.len());
    // With an empty start the access vias of the live members stay in the engine, where the check
    // of a point a search ends at sees them, until their member is routed.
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
    let before = local.check_local(area);
    let equal_ok = phase.ties;
    // Edits add index items that every query reads one by one: the index is built again once
    // they are a fraction of the built ones.
    let built = local.index.all().count();
    let compact = |local: &mut Engine| {
        if local.index.added() > 64.max(built / 8) && local.compact().is_err() {
            return false;
        }
        true
    };
    if before.is_empty() {
        return (none, 0, false, 0, 0, ClipStat::default());
    }
    if !all {
        // The first pass has no markers yet: the violations of the routes are the first.
        let ms: Vec<Marker> = before
            .iter()
            .map(|x| {
                let gi = group(x.rule);
                (x.layer, x.rect, marker_at(o, phase, gi, k))
            })
            .collect();
        mark_more(kit, &router.graph, &mut extra, &ms);
    }
    // The queue: nearest to a violation first, then the order of the members.
    let distance = |i: usize| -> i64 {
        let p = &members[i];
        let rects = p
            .wires
            .iter()
            .map(line_of)
            .chain(p.vias.iter().map(|v| Rect { lo: v.at, hi: v.at }))
            .chain(p.points.iter().map(|t| Rect { lo: t.1, hi: t.1 }));
        let Some(me) = hull(rects, 0) else {
            return i64::MAX;
        };
        before
            .iter()
            .map(|v| {
                if v.owners.contains(&Some(Owner::Net(ids[i]))) {
                    return 0;
                }
                let dx = i64::from(v.rect.lo.x.max(me.lo.x)) - i64::from(v.rect.hi.x.min(me.hi.x));
                let dy = i64::from(v.rect.lo.y.max(me.lo.y)) - i64::from(v.rect.hi.y.min(me.hi.y));
                dx.max(dy).max(0)
            })
            .min()
            .unwrap_or(i64::MAX)
    };
    // The owners of a violation whose low corner is inside the clip come first: those are the
    // violations the clip is for; the owners of one in the ring only come by distance.
    let owns_inside = |i: usize| -> bool {
        before
            .iter()
            .any(|v| v.owners.contains(&Some(Owner::Net(ids[i]))) && w.rect.contains(v.rect.lo))
    };
    // With an empty start the queue holds the members that start empty and the owners of the
    // violations the clip counts that start inside it (a violation of a net that keeps its metal
    // is not among those of the window's plan); the other members come when a violation names
    // them.
    let mut order: Vec<usize> = (0..members.len())
        .filter(|&i| live[i] && (!phase.empty || members[i].empty || owns_inside(i)))
        .collect();
    order.sort_by_key(|&i| (!owns_inside(i), distance(i), i));
    if !all {
        // The owners of a violation of the window.
        order.retain(|&i| {
            before
                .iter()
                .any(|v| v.owners.contains(&Some(Owner::Net(ids[i]))))
        });
    }
    let mut viol: Vec<Violation> = before.clone();
    // An empty start is empty in the checker too: the old metal of every live member leaves the
    // engine and each member goes back in at its first try (or with its old metal when its search
    // fails), so the shapes of members not routed yet are no obstacle, no short and no marker.
    let mut present = vec![true; members.len()];
    if phase.empty {
        let floor = (kit.xs[1] - kit.xs[0]) / 4;
        for i in (0..members.len()).filter(|&i| live[i] && members[i].empty) {
            let (_, _) = edit_with_parts(&mut local, &mine[i], &[], floor, area);
            mine[i] = Vec::new();
            present[i] = false;
        }
        if !compact(&mut local) {
            return (none, 0, false, 0, 0, ClipStat::default());
        }
        viol = local.check_local(area);
    }
    let mut queued = vec![false; members.len()];
    for &i in &order {
        queued[i] = true;
    }
    let mut queue: std::collections::VecDeque<usize> = order.into_iter().collect();
    let mut tries = vec![0u32; members.len()];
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
    // The best state a keep-every window passed, when it is below the start: the metal, the
    // points and which members changed.
    let mut best: Best<Snap> = Best::new(before.len(), equal_ok);
    let mut searches = 0u64;
    let mut failed = 0u64;
    // The violations after the first sweep: when every member that was in the queue at the start
    // has had its turn once.
    let mut first: Option<usize> = None;
    let mut sweep_left = queue.len();
    while let Some(i) = queue.pop_front() {
        if sweep_left == 0 && first.is_none() {
            first = Some(local.check_local(area).len());
        }
        sweep_left = sweep_left.saturating_sub(1);
        queued[i] = false;
        if tries[i] >= limit {
            continue;
        }
        tries[i] += 1;
        placed[i] = true;
        let p = &members[i];
        let me = ids[i];
        let m = p.margin;
        let lo = (
            p.lo.0.saturating_sub(m).max(w.lo.0),
            p.lo.1.saturating_sub(m).max(w.lo.1),
        );
        let hi = (
            p.hi.0.saturating_add(m).min(w.hi.0),
            p.hi.1.saturating_add(m).min(w.hi.1),
        );
        let bx = Rect {
            lo: Point {
                x: kit.xs[usize::from(lo.0)],
                y: kit.ys[usize::from(lo.1)],
            },
            hi: Point {
                x: kit.xs[usize::from(hi.0) + 1],
                y: kit.ys[usize::from(hi.1) + 1],
            },
        };
        // The marks: the shapes around the window and the current metal of the other members
        // within reach of the box.
        let near = grown(bx, reach);
        // The whole marks, not only those about the box: the extension for the minimum area
        // reads the marks out to the window.
        router.graph.marks.clone_from(base);
        mark_others(router, &ids, &current, &access, &placed, i, near);
        // The pads of its own access vias are its metal for the search, but for a pin that is
        // offered other points: its pad leaves with the pin, so a point beside it is not priced
        // against it.
        mark_own_pads(&mut router.graph, kit, input, me, near, &access[i]);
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
            // A point a search ends at must keep its via clean against the shapes of the window
            // engine now, the routed metal of the net itself left out (it is ripped with it) and
            // the access vias of its other pins in.
            let pin_shapes: Vec<(u32, Vec<Shape>)> = access[i]
                .iter()
                .map(|x| (x.0, terminal_shapes(input, me, &x.1)))
                .collect();
            let valid = |pin: u32, alt: &Terminal| {
                let others: Vec<Shape> = pin_shapes
                    .iter()
                    .filter(|x| x.0 != pin)
                    .flat_map(|x| x.1.iter().copied())
                    .collect();
                via_clean_in(&local, &rules, kit, input, me, alt, &Own::Ripped(&others))
            };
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
            let r = grow_tree(
                router, w.lo, p.net, p.cells, bx, terms, &extra, search, &valid,
            );
            searches += r.searches;
            if r.failed {
                failed += 1;
                if !present[i] {
                    // Its old metal goes back, with its violations as markers for the others,
                    // and the state counts again.
                    let old = shapes_of(kit, input, me, &current[i].0, &current[i].1);
                    let floor = (kit.xs[1] - kit.xs[0]) / 4;
                    let acc = std::mem::take(&mut kept_acc[i]);
                    let (n, _) = edit_with_parts(&mut local, &acc, &old, floor, area);
                    mine[i] = n;
                    present[i] = true;
                    if !compact(&mut local) {
                        return (
                            none,
                            searches,
                            true,
                            failed,
                            most(&tries),
                            ClipStat::default(),
                        );
                    }
                    viol = local.check_local(area);
                    if keep && present.iter().all(|&b| b) {
                        best.offer(viol.len(), || {
                            (current.clone(), access.clone(), changed.clone())
                        });
                    }
                    let mut fresh: Vec<Marker> = Vec::new();
                    let mut owners: Vec<usize> = Vec::new();
                    for x in &viol {
                        if !x.owners.contains(&Some(Owner::Net(me))) {
                            continue;
                        }
                        fresh.push((x.layer, x.rect, marker_at(o, phase, group(x.rule), k)));
                        for ow in x.owners.into_iter().flatten() {
                            if let Owner::Net(id) = ow
                                && id != me
                            {
                                owners.extend(
                                    ids.iter()
                                        .enumerate()
                                        .filter(|&(_, &n)| n == id)
                                        .map(|(j, _)| j),
                                );
                            }
                        }
                    }
                    mark_more(kit, &router.graph, &mut extra, &fresh);
                    owners.sort_unstable();
                    owners.dedup();
                    for j in owners {
                        if live[j] && !queued[j] && tries[j] < limit {
                            queued[j] = true;
                            queue.push_back(j);
                        }
                    }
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
        // patch is kept only when the parts around it hold no more violations.
        let mut patch_only = false;
        if present[i] && wires == current[i].0 && vias == current[i].1 {
            let now = shapes_of(kit, input, me, &wires, &vias);
            let patches = corner_patches(kit, &viol, me, &now, &wires);
            if patches.is_empty() {
                continue;
            }
            wires.extend(patches);
            patch_only = true;
        }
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
            keep && !patch_only,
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
        // The corner spacing violations of the new metal get a patch (a wire past the other
        // shape), which stays when the parts around it hold no more violations.
        if out.kept && !patch_only {
            let patches = corner_patches(kit, &out.now, me, &news, &wires);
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
                if second.kept {
                    wires = more;
                    out = second;
                }
            }
        }
        // The violations at the new metal are more markers for the later searches, kept or not.
        let mut fresh: Vec<Marker> = Vec::new();
        let mut others: Vec<usize> = Vec::new();
        let mut own = false;
        for x in &out.now {
            if !x.owners.contains(&Some(Owner::Net(me))) {
                continue;
            }
            own = true;
            let gi = group(x.rule);
            fresh.push((x.layer, x.rect, marker_at(o, phase, gi, k)));
            for ow in x.owners.into_iter().flatten() {
                if let Owner::Net(id) = ow
                    && id != me
                {
                    others.extend(
                        ids.iter()
                            .enumerate()
                            .filter(|&(_, &n)| n == id)
                            .map(|(j, _)| j),
                    );
                }
            }
        }
        if keep {
            // The prices of the clip decay after every reroute (`TritonRoute-WXL` Alg. 12).
            decay(&mut extra, phase.decay);
        }
        mark_more(kit, &router.graph, &mut extra, &fresh);
        if out.kept {
            present[i] = true;
            current[i] = (wires, vias);
            access[i] = now;
            changed[i] = true;
            if keep && present.iter().all(|&b| b) {
                best.offer(viol.len(), || {
                    (current.clone(), access.clone(), changed.clone())
                });
            }
            others.sort_unstable();
            others.dedup();
            for j in others {
                if live[j] && !queued[j] && tries[j] < limit {
                    queued[j] = true;
                    queue.push_back(j);
                }
            }
            if own && !queued[i] && tries[i] < limit {
                queued[i] = true;
                queue.push_back(i);
            }
        }
    }
    // A member whose try never came (or failed in the end) has its old metal in the engine.
    {
        let floor = (kit.xs[1] - kit.xs[0]) / 4;
        for i in 0..members.len() {
            if !present[i] {
                let old = shapes_of(kit, input, ids[i], &current[i].0, &current[i].1);
                let acc = std::mem::take(&mut kept_acc[i]);
                let (n, _) = edit_with_parts(&mut local, &acc, &old, floor, area);
                mine[i] = n;
                present[i] = true;
            }
        }
    }
    if keep {
        let Some((bc, ba, bch)) = best.snap else {
            let stat = clip_stat(
                phase,
                members,
                &tries,
                first.unwrap_or_else(|| local.check_local(area).len()),
            );
            return (none, searches, true, failed, most(&tries), stat);
        };
        // The engine holds the last state: put the best one in before the check.
        let floor = (kit.xs[1] - kit.xs[0]) / 4;
        for i in 0..members.len() {
            if bc[i] == current[i] {
                continue;
            }
            let news = shapes_of(kit, input, ids[i], &bc[i].0, &bc[i].1);
            let (n, _) = edit_with_parts(&mut local, &mine[i], &news, floor, area);
            mine[i] = n;
            if !compact(&mut local) {
                return (
                    none,
                    searches,
                    true,
                    failed,
                    most(&tries),
                    ClipStat::default(),
                );
            }
        }
        (current, access, changed) = (bc, ba, bch);
    }
    let stat = clip_stat(
        phase,
        members,
        &tries,
        first.unwrap_or_else(|| local.check_local(area).len()),
    );
    if !written_back(local.check_local(area).len(), before.len(), equal_ok) {
        return (none, searches, true, failed, most(&tries), stat);
    }
    let out: Vec<Routed> = current
        .into_iter()
        .zip(changed)
        .zip(access)
        .map(|((c, ch), a)| ch.then_some((c.0, c.1, a)))
        .collect();
    (out, searches, false, failed, most(&tries), stat)
}

/// The check and reroute loop of a first-pass window: the pieces just routed are the members of
/// the queue of [`run_queue`], and those that own a violation of the window are ripped up and
/// routed again at most `first_inner` times, among the metal of the others, as in the first
/// iteration of `TritonRoute` (A. B. Kahng, L. Wang, B. Xu, IEEE TCAD 2021, Alg. 1 and p. 9:
/// `maxIter` 1). `fixed` holds per piece its terminals with a fixed point (pins and the crossings
/// the earlier windows fixed), `failed` the pieces whose first search failed (they stay as they
/// are). The points chosen at free crossings stay, so the windows of later colours meet them.
/// `out` holds the pieces in order and is updated in place. Memory per window: the clone of the
/// base marks held while the loop runs, and the engine of the shapes around the window and the
/// pieces' metal with the dead shapes of the edits, up to `first_inner` x 2 x the pieces' metal.
#[allow(clippy::too_many_arguments, reason = "the state of one window")]
pub(super) fn first_pass_queue(
    o: &DetailedOptions,
    w: &PrepWindow,
    pieces: &[Piece],
    fixed: &[Vec<FixedTerm>],
    failed: &[bool],
    cx: &Context<'_>,
    router: &mut Router<'_>,
    search: &mut Search,
    base: &Marks,
    out: &mut WindowOut,
) {
    let (kit, input) = (router.kit, router.input);
    let mut members: Vec<Member<'_>> = Vec::with_capacity(pieces.len());
    let mut live: Vec<bool> = Vec::with_capacity(pieces.len());
    let (mut w0, mut v0) = (0usize, 0usize);
    for (k, p) in pieces.iter().enumerate() {
        let (we, ve) = (out.ends[k].0 as usize, out.ends[k].1 as usize);
        let mut terms: Vec<Term> = Vec::new();
        let mut points: Vec<(u8, Point, Option<u32>)> = Vec::new();
        let mut whole = true;
        for (l, at, pin, t) in &fixed[k] {
            points.push((*l, *at, *pin));
            terms.push(t.clone());
        }
        // The points the search chose at its free crossings are fixed now.
        for &c in &p.crosses {
            if let Ok(i) = out.cross.binary_search_by_key(&c, |x| x.0) {
                let (_, l, at) = out.cross[i];
                if let Some(n) = router.graph.grid_node(kit, usize::from(l), at) {
                    terms.push(Term {
                        nodes: vec![n],
                        pad: false,
                        free: None,
                        price: vec![0],
                        ..Term::default()
                    });
                    points.push((l, at, None));
                } else {
                    // A chosen crossing without a node: the piece cannot be routed again.
                    whole = false;
                }
            }
        }
        live.push(whole && !failed[k] && terms.len() >= 2);
        members.push(Member {
            net: p.net,
            cells: &p.cells,
            terms,
            points,
            wires: out.wires[w0..we].to_vec(),
            vias: out.vias[v0..ve].to_vec(),
            access: Vec::new(),
            lo: p.lo,
            hi: p.hi,
            margin: o.margin as u16,
            empty: false,
        });
        w0 = we;
        v0 = ve;
    }
    // The shapes around the window: the fixed shapes and the metal of the earlier windows.
    let q = grown(w.rect, gap(kit) + kit.tech.max_halo());
    let mut context: Vec<Shape> = Vec::new();
    context.extend(cx.store.shapes_in(q));
    for e in &cx.earlier {
        let (mut wf, mut vf) = (0usize, 0usize);
        for (k, &net) in e.nets.iter().enumerate() {
            let (we, ve) = (e.ends[k].0 as usize, e.ends[k].1 as usize);
            let id = input.nets[net as usize].id;
            context.extend(
                shapes_of(kit, input, id, &e.wires[wf..we], &e.vias[vf..ve])
                    .into_iter()
                    .filter(|s| touches(q, s.rect)),
            );
            wf = we;
            vf = ve;
        }
    }
    let win = RWin {
        lo: w.lo,
        hi: w.hi,
        rect: w.rect,
        level: 0,
        colour: w.colour,
        viols: Vec::new(),
    };
    let (news, searches, kept_old, _, most_tries, _) = run_queue(
        kit,
        input,
        o,
        &win,
        router,
        search,
        &members,
        &live,
        (cx.store.tech().clone(), cx.store.scope(), context),
        base,
        &[],
        1,
        false,
        o.first_inner,
        &Phase::search(o),
        grown(win.rect, gap(kit)),
    );
    out.searches += searches;
    out.queue_searches += searches;
    out.queue_most_tries = out.queue_most_tries.max(most_tries);
    if !kept_old {
        out.queue_changed += news.iter().flatten().count() as u64;
    }
    if kept_old || news.iter().all(Option::is_none) {
        return;
    }
    let (mut wires, mut vias) = (Vec::with_capacity(out.wires.len()), Vec::new());
    let mut ends = Vec::with_capacity(out.ends.len());
    for (k, r) in news.into_iter().enumerate() {
        if let Some((w, v, _)) = r {
            wires.extend(w);
            vias.extend(v);
        } else {
            wires.extend_from_slice(&members[k].wires);
            vias.extend_from_slice(&members[k].vias);
        }
        ends.push((wires.len() as u32, vias.len() as u32));
    }
    out.wires = wires;
    out.vias = vias;
    out.ends = ends;
}

/// The distance in widths from a marker within which a net that has a shape on the marker's
/// layer starts empty in an end-game clip (the reference detailed router rips the nets with a
/// shape within two widths of the marker box first).
const EMPTY_WIDTHS: i32 = 2;

/// Whether routing layer `l` of the kit is the layer `layer` of a marker or a metal next to it
/// (a marker on a cut layer belongs to the metals above and below).
fn near_layer(kit: &Kit<'_>, l: usize, layer: u16) -> bool {
    kit.layers[l].lib == layer
        || kit.pairs.get(l).is_some_and(|p| p.cut_lib == layer)
        || (l > 0 && kit.pairs[l - 1].cut_lib == layer)
}

/// The nets a window rips up, as (net, owns a violation of the window, starts empty). In the
/// search: those that own one of its violations, and at level 1 also those with metal next to
/// one. In an end-game clip (`Scope::All`): every net with metal in the clip, and of those the
/// owners and the nets with a shape on the layer of a violation within `EMPTY_WIDTHS` widths of
/// it start empty. By net index, sorted.
fn ripped_of(
    kit: &Kit<'_>,
    engine: &Engine,
    w: &RWin,
    viols: &[Violation],
    index_of: &impl Fn(u32) -> Option<u32>,
    scope: Scope,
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
    let metal = |l: &super::graph::LayerInfo| l.lib;
    let mut empty: Vec<u32> = Vec::new();
    if scope == Scope::All {
        for info in &kit.layers {
            for (p, _, _) in engine.maxrects(metal(info), w.rect) {
                add(engine.polys[p as usize].owner, &mut nets);
            }
        }
        empty.clone_from(&owners);
        for &v in &w.viols {
            let x = viols[v as usize];
            for (l, info) in kit.layers.iter().enumerate() {
                if !near_layer(kit, l, x.layer) {
                    continue;
                }
                let q = grown(x.rect, EMPTY_WIDTHS * info.width);
                for (p, _, _) in engine.maxrects(metal(info), q) {
                    add(engine.polys[p as usize].owner, &mut empty);
                }
            }
        }
        empty.sort_unstable();
        empty.dedup();
    }
    if w.level >= 1 {
        for &v in &w.viols {
            let x = viols[v as usize];
            let reach = kit.tech.max_spacing(usize::from(x.layer));
            let q = grown(x.rect, reach);
            for (l, info) in kit.layers.iter().enumerate() {
                if !near_layer(kit, l, x.layer) {
                    continue;
                }
                for (p, _, _) in engine.maxrects(metal(info), q) {
                    add(engine.polys[p as usize].owner, &mut nets);
                }
            }
        }
    }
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

/// The state the repair works on.
pub(super) struct Repair<'a> {
    pub kit: &'a Kit<'a>,
    /// The input after the windows: the terminals at the points the first pass chose.
    pub input: &'a DetailedInput,
    /// The input with the sets of points per pin (`DetailedNet::alts`).
    pub sets: &'a DetailedInput,
    pub guides: &'a [NetGuide],
    pub options: &'a DetailedOptions,
}

impl Repair<'_> {
    /// Builds the engine over the fixed shapes of `fixed` and the routes, runs the iterations and
    /// returns the routes kept, the terminals of the nets whose pins moved (empty for the others)
    /// and the report. With `repair_access` the vias of the pins that have a set of points are in
    /// `routes` and not in `fixed`.
    ///
    /// # Errors
    /// `KRN0003` when `job` is cancelled; the errors of the engine build.
    pub(super) fn run(
        &self,
        tech: &Arc<Tech>,
        fixed: Vec<Shape>,
        routes: Vec<RoutedNet>,
        job: &Job,
        phases: &Phased,
    ) -> Result<Repaired, Diagnostic> {
        let (kit, input, o) = (self.kit, self.input, self.options);
        let on = o.access_points && o.repair_access;
        // The terminals of the nets whose pins moved, now and in the best state.
        let mut cur_terms: Vec<Vec<Terminal>> = vec![Vec::new(); input.nets.len()];
        let mut best_terms: Vec<Vec<Terminal>> = vec![Vec::new(); input.nets.len()];
        let mut report = RepairReport::default();
        // The engine of the fixed shapes and the routes.
        let mut shapes: Vec<Shape> = fixed;
        let mut store: Vec<NetGeom> = Vec::with_capacity(routes.len());
        let (mut wire_dbu, mut n_vias) = (0u64, 0u64);
        for (k, r) in routes.iter().enumerate() {
            let id = input.nets[k].id;
            let mut g = NetGeom::default();
            for w in &r.wires {
                g.wires.push((*w, shapes.len() as u32));
                shapes.push(wire_shape(kit, w, id));
                wire_dbu += wire_len(w);
            }
            for v in &r.vias {
                g.vias.push((*v, shapes.len() as u32));
                via_shapes(input, v, id, &mut shapes);
                n_vias += 1;
            }
            store.push(g);
        }
        job.charge(shapes.len() as u64)?;
        let tech = Arc::clone(tech);
        let (mut built, _) = phases.serial("repair_build", || {
            Engine::build(tech, shapes, sc_drc::Scope::Routed)
        })?;
        let engine = &mut built;
        let (rss, hwm) = super::counters::resident_kib();
        report.rss.push(("repair_built", rss, hwm));
        let tiles = check_tiles(engine, Partition::Adaptive)?;
        let mut by_tile: Vec<Vec<Violation>> = {
            let e: &Engine = engine;
            phases.map("check", &tiles, |_, t| {
                job.check()?;
                Ok(e.check_region(*t))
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
        let mut cur = Violations::new(&by_tile, 1);
        report
            .iterations
            .push(count(cur.per_rule, 0, wire_dbu, n_vias));
        let mut best = (report.iterations[0].violations, 0u32);
        // The routes of the best state; the first pass to begin with.
        let mut best_routes: Vec<RoutedNet> = routes;
        // The history of every place that had a violation, sorted by place.
        let mut history: Vec<(MarkKey, u64)> = Vec::new();
        let tile_index = TileIndex::new(&tiles);
        // Flags per net for the plans of a colour; all false between colours.
        let mut claimed = vec![false; input.nets.len()];
        // The nets whose metal changed since the best state was copied, sorted and once each.
        let mut changed: Vec<u32> = Vec::new();
        let g = gap(kit);
        let halo = kit.tech.max_halo();
        let nx = kit.xs.len() - 1;
        let mut totals: Vec<i128> = vec![i128::from(best.0)];
        // The states the searches expanded per iteration, indexed like `totals` (0 for the first
        // pass).
        let mut pops: Vec<u64> = vec![0];
        // The phase and where in the trace it began: the stop rules count from there.
        let mut phase = Phase::search(o);
        let mut refused_seen: std::collections::BTreeMap<(i32, i32, i32, i32), u64> =
            std::collections::BTreeMap::new();
        let (mut phase_at, mut phase_k) = (0usize, 0u32);
        report.stop = RepairStop::Iterations;
        report.pops.push(0);
        report.busy_ns.push(0);
        for k in 1..=o.iterations {
            let clash = phase.centred;
            // The iteration the prices come from: an end game starts them again from the base.
            let pk = if clash { k - phase_k } else { k };
            let viols: &[Violation] = &cur.list;
            if viols.is_empty() {
                report.stop = RepairStop::Clean;
                break;
            }
            // How long each violation has been there, and the levels: a violation seen in
            // `stuck` iterations in a row lifts its window.
            let stuck = o.stuck.max(1);
            let levels: Vec<u32> = {
                let since = &cur.since;
                sc_kernel::map_range(viols.len(), |i| ((k - since[i]) / stuck).min(MAX_LEVEL))
            };
            // The markers: the violations by group, then their history.
            let adds: Vec<(MarkKey, u64)> = sc_kernel::map_range(viols.len(), |i| {
                let v = &viols[i];
                let gi = group(v.rule);
                ((v.layer, v.rect), marker_at(o, &phase, gi, pk))
            });
            let markers = MarkerIndex::new(
                kit,
                merge_markers(&mut history, adds, u64::from(o.history_step) * 16),
            );
            let mut wins = if clash {
                phases.serial("clips", || clash_windows(kit, &phase, viols))
            } else {
                windows_of(kit, o, k, viols, &levels)
            };
            let colours = colour_windows(kit, &mut wins, g);
            let prices = prices_at(o, pk, clash);
            let (mut busy_it, mut pops_it) = (0u64, 0u64);
            let mut stat = RepairIter {
                windows: wins.len() as u64,
                colours: u64::from(colours),
                escalated: wins.iter().filter(|w| w.level > 0).count() as u64,
                clash,
                ..RepairIter::default()
            };
            job.charge(wins.len() as u64)?;
            let mut dirty: Vec<Rect> = Vec::new();
            let mut of_colour: Vec<Vec<u32>> = vec![Vec::new(); colours as usize];
            for (w, win) in wins.iter().enumerate() {
                of_colour[win.colour as usize].push(w as u32);
            }
            for mine in of_colour {
                let pins = Pins {
                    base: input,
                    sets: self.sets,
                    cur: &cur_terms,
                    on,
                };
                // The nets with metal in each window, and the one window that takes each: a net
                // is ripped in one window of a colour, because two windows would each count on
                // the kept metal that the other one lost to join its terminals.
                let mut wanted: Vec<Vec<Wanted>> = {
                    let e: &Engine = engine;
                    let st: &[NetGeom] = &store;
                    phases.map("claim", &mine, |_, &w| {
                        job.check()?;
                        let w = &wins[w as usize];
                        // Only a net that has a plan here can claim: `ripped_of` also names nets
                        // by the half width of their metal and by metal next to a violation.
                        let mut v = ripped_of(kit, e, w, viols, &index_of, phase.scope);
                        v.retain(|x| meets(&st[x.0 as usize], w.rect));
                        Ok(v)
                    })?
                };
                one_window_per_net(&mut wanted, &mut claimed, k as usize);
                // The plans of the claimed nets, in parallel.
                let mut plans: Vec<Vec<RipPlan>> = {
                    let (st, want): (&[NetGeom], &[Vec<Wanted>]) = (&store, &wanted);
                    phases.map("rip", &mine, |i, &w| {
                        job.check()?;
                        let w = &wins[w as usize];
                        let mut v: Vec<RipPlan> = want[i]
                            .iter()
                            .filter_map(|&(n, _, empty)| {
                                plan_of(kit, input, &pins, &st[n as usize], n, w.rect).map(|p| {
                                    RipPlan {
                                        empty,
                                        defer: phase.empty && !empty,
                                        ..p
                                    }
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
                        v.sort_by_key(|p| (p.terms.iter().any(|t| t.2.is_some()), hp(p), p.net));
                        Ok(v)
                    })?
                };
                // The rip-up: one edit for the colour, the windows in order. A net that keeps
                // its metal in an end-game clip is not ripped until a route of it is written back.
                let rects: Vec<Rect> = mine.iter().map(|&w| wins[w as usize].rect).collect();
                phases.serial("edit", || {
                    rip_edit(
                        kit,
                        input,
                        engine,
                        &mut store,
                        (&mut wire_dbu, &mut n_vias),
                        (&mut changed, &mut dirty),
                        &mut plans,
                        &rects,
                        &|_, _, p| !p.defer,
                    );
                });
                // The routes, in parallel.
                let outs: Vec<Window> = {
                    let e: &Engine = engine;
                    let pl = &plans;
                    // The costly windows (by the terminals of their plans) start first, so no
                    // large one is left for the end; the results go back to their slots.
                    let mut idx: Vec<usize> = (0..mine.len()).collect();
                    // A clip routes every net of its queue among the metal of all the others, so
                    // its work grows with the nets times their terminals; the search window is
                    // sized by its terminals.
                    let cost = |i: usize| {
                        let t = pl[i].iter().map(|p| p.terms.len()).sum::<usize>();
                        if clash { t * pl[i].len().max(1) } else { t }
                    };
                    idx.sort_by_key(|&i| (std::cmp::Reverse(cost(i)), i));
                    let got = phases.map("repair", &idx, |_, &i| {
                        job.check()?;
                        let w = &wins[mine[i] as usize];
                        let ms: Vec<Marker> = markers
                            .of(nx, w.lo, w.hi)
                            .into_iter()
                            .map(|m| markers.markers[m as usize])
                            .collect();
                        Ok(route_plans(
                            kit,
                            input,
                            &pins,
                            self.guides,
                            o,
                            prices,
                            e,
                            w,
                            &pl[i],
                            &ms,
                            pk,
                            &phase,
                        ))
                    })?;
                    let mut slots: Vec<Option<Window>> = (0..mine.len()).map(|_| None).collect();
                    for (&i, r) in idx.iter().zip(got) {
                        slots[i] = Some(r);
                    }
                    slots.into_iter().flatten().collect()
                };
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
                        &rects,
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
                            if clash {
                                report.endgame.merge(&c);
                            } else {
                                report.search.merge(&c);
                            }
                        }
                        if *kept {
                            stat.kept += 1;
                        }
                        stat.failed_searches += failed;
                        if clash {
                            if !ps.is_empty() {
                                stat.clips_run += 1;
                            }
                            // The members searched, and those whose work a refused clip gave
                            // back.
                            stat.ripped += clip.searched;
                            if *kept {
                                stat.refused_work += clip.searched;
                            }
                        }
                        stat.clip_first += clip.first;
                        stat.clip_empty += clip.empty;
                        stat.clip_searched += clip.searched;
                        stat.clip_named += clip.named;
                        stat.most_tries = stat.most_tries.max(*most);
                        for (p, r) in ps.iter().zip(routed) {
                            if p.terms.is_empty() && p.inside.is_empty() && p.inside_vias.is_empty()
                            {
                                continue;
                            }
                            if p.defer && r.is_none() {
                                // It kept its metal in the engine and nothing named it.
                                continue;
                            }
                            if !clash {
                                stat.ripped += 1;
                            }
                            let (wires, vias, at) = if let Some((w, v, a)) = r {
                                (w.clone(), v.clone(), a.clone())
                            } else {
                                if *kept && !clash {
                                    stat.refused_work += 1;
                                }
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
                            let (ids, d, _) = engine.edit_rects(&[], &add);
                            new_ids.extend(ids);
                            dirty.extend(d);
                            add.clear();
                        }
                    }
                    // One edit for the colour, the new shapes numbered in window order.
                    let (ids, d, _) = engine.edit_rects(&[], &add);
                    new_ids.extend(ids);
                    dirty.extend(d);
                    let mut it = new_ids.into_iter();
                    for (net, wires, vias, at) in what {
                        // The pins that went to another point.
                        for (pin, t) in at {
                            let now = terminals_now(&cur_terms, input, net as usize)[pin as usize];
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
                                wire_dbu += wire_len(&w);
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
                                n_vias += 1;
                                g.vias.push((v, s));
                            }
                        }
                    }
                });
            }
            // The removed shapes and polygons stay in the engine until it is built again: once
            // they are as many as the live ones, build it from the live shapes and renumber.
            if engine.shapes.len() > 2 * engine.live_shapes {
                let (e, map) = phases.serial("rebuild", || rebuild(engine))?;
                *engine = e;
                for g in &mut store {
                    for w in &mut g.wires {
                        w.1 = map[w.1 as usize];
                    }
                    for v in &mut g.vias {
                        v.1 = map[v.1 as usize];
                    }
                }
            } else if engine.index.added() > engine.index.all().count() / 2 {
                phases.serial("compact", || engine.compact())?;
            }
            // The regions whose shapes changed, checked again.
            let reach = halo + 2;
            let again: Vec<u32> = tile_index.touched(&tiles, &dirty, reach);
            let fresh = {
                let e: &Engine = engine;
                phases.map("check", &again, |_, &t| {
                    job.check()?;
                    Ok(e.check_region(tiles[t as usize]))
                })?
            };
            // Only the lists of the regions checked again change: the violation list takes
            // their old lists out and their new lists in.
            cur.replace(
                again.iter().flat_map(|&t| by_tile[t as usize].iter()),
                fresh.iter().flatten(),
                k + 1,
            );
            for (t, v) in again.into_iter().zip(fresh) {
                by_tile[t as usize] = v;
            }
            changed.sort_unstable();
            changed.dedup();
            let mut it = count(cur.per_rule, k, wire_dbu, n_vias);
            it.windows = stat.windows;
            it.colours = stat.colours;
            it.escalated = stat.escalated;
            it.ripped = stat.ripped;
            it.refused_work = stat.refused_work;
            it.failed_searches = stat.failed_searches;
            it.clips_run = stat.clips_run;
            it.kept = stat.kept;
            it.most_tries = stat.most_tries;
            it.moved = stat.moved;
            it.clash = clash;
            it.clip_first = stat.clip_first;
            it.clip_empty = stat.clip_empty;
            it.clip_searched = stat.clip_searched;
            it.clip_named = stat.clip_named;
            let total = it.violations;
            report.iterations.push(it);
            totals.push(i128::from(total));
            pops.push(pops_it);
            report.pops.push(pops_it);
            report.busy_ns.push(busy_it);
            report.stop_iteration = k;
            if total < best.0 {
                best = (total, k);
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
            if total == 0 {
                report.stop = RepairStop::Clean;
                break;
            }
            match next_step(o, &phase, &totals, &pops, phase_at, best.1, phase_k, k) {
                Next::Go => {}
                Next::Switch => {
                    let (rss, hwm) = super::counters::resident_kib();
                    report.rss.push(("search_end", rss, hwm));
                    phase = Phase::clash(o);
                    (phase_at, phase_k) = (totals.len() - 1, k);
                }
                Next::Stop(why) => {
                    report.stop = why;
                    report.stop_rate = removed_per_mpop(&totals, &pops, phase_at).unwrap_or(0.0);
                    break;
                }
            }
        }
        report.best = best.1;
        let (rss, hwm) = super::counters::resident_kib();
        report.rss.push(("repair_end", rss, hwm));
        Ok((best_routes, best_terms, report))
    }
}

/// What the repair gives back: the routes, the terminals of the nets whose pins moved and the report.
type Repaired = (Vec<RoutedNet>, Vec<Vec<Terminal>>, RepairReport);

/// What a window gave a net: the net, its wires, its vias and the points of its pins with a set.
type Landed = (u32, Vec<RoutedWire>, Vec<RoutedVia>, Vec<(u32, Terminal)>);

/// A new engine of the live shapes of `e`, in their order, and the new index of each old shape
/// (`u32::MAX` for a removed one).
fn rebuild(e: &Engine) -> Result<(Engine, Vec<u32>), Diagnostic> {
    let mut map = vec![u32::MAX; e.shapes.len()];
    let mut shapes = Vec::new();
    for (k, (s, a)) in e.shapes.iter().zip(&e.shape_alive).enumerate() {
        if *a {
            map[k] = shapes.len() as u32;
            shapes.push(*s);
        }
    }
    let (n, _) = Engine::build(e.tech.clone(), shapes, e.scope)?;
    Ok((n, map))
}

/// The violations of all regions in the canonical order, each once, kept between iterations. A
/// violation on the edge of two regions may come from both lists, so each entry counts the lists
/// that hold it and goes when no list does. An iteration changes the lists of the regions it
/// checked again only: `replace` sorts the violations of those lists (old ones taken out, new
/// ones put in) and merges that delta into the list, which is one block copy of the entries
/// that stay and a search per changed violation. The count per rule is kept with it, and each
/// entry keeps the iteration since which it was in the list without a break.
struct Violations {
    list: Vec<Violation>,
    /// The lists that hold each violation.
    held: Vec<u32>,
    /// The first iteration whose list had each violation, in an unbroken run.
    since: Vec<u32>,
    /// The violations per rule, by the index of the rule in `Rule::ALL`.
    per_rule: [u64; Rule::ALL.len()],
}

impl Violations {
    /// The violations of the lists of `by_tile`, first seen in iteration `since`.
    fn new(by_tile: &[Vec<Violation>], since: u32) -> Violations {
        let mut all: Vec<Violation> = by_tile.iter().flatten().copied().collect();
        sc_kernel::sort_by_key(&mut all, |x| *x);
        let mut out = Violations {
            list: Vec::new(),
            held: Vec::new(),
            since: Vec::new(),
            per_rule: [0; Rule::ALL.len()],
        };
        for v in all {
            if out.list.last() == Some(&v) {
                *out.held.last_mut().unwrap_or(&mut 0) += 1;
            } else {
                out.per_rule[v.rule as usize] += 1;
                out.list.push(v);
                out.held.push(1);
                out.since.push(since);
            }
        }
        out
    }

    /// Takes the violations of the lists `old` out and those of the lists `new` in; a violation
    /// that enters is first seen in iteration `since`.
    fn replace<'a>(
        &mut self,
        old: impl Iterator<Item = &'a Violation>,
        new: impl Iterator<Item = &'a Violation>,
        since: u32,
    ) {
        let mut delta: Vec<(Violation, i64)> = old.map(|v| (*v, -1)).collect();
        delta.extend(new.map(|v| (*v, 1)));
        sc_kernel::sort_by_key(&mut delta, |d| d.0);
        let cap = self.list.len() + delta.len();
        let (mut list, mut held, mut first) = (
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
            Vec::with_capacity(cap),
        );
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
            first.extend_from_slice(&self.since[at..p]);
            at = p;
            let present = self.list.get(at) == Some(&v);
            let now = by + if present { i64::from(self.held[at]) } else { 0 };
            if present {
                if now <= 0 {
                    self.per_rule[v.rule as usize] -= 1;
                } else {
                    list.push(v);
                    held.push(now as u32);
                    first.push(self.since[at]);
                }
                at += 1;
            } else if now > 0 {
                self.per_rule[v.rule as usize] += 1;
                list.push(v);
                held.push(now as u32);
                first.push(since);
            }
        }
        list.extend_from_slice(&self.list[at..]);
        held.extend_from_slice(&self.held[at..]);
        first.extend_from_slice(&self.since[at..]);
        (self.list, self.held, self.since) = (list, held, first);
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

/// Rips the plans `go(window, plan)` selects out of the engine and the store: their lost metal
/// goes, the parts of it outside the window come back as new shapes (numbered in window order, as
/// one edit per window would number them). `wire_dbu` and `n_vias` are the totals of the store,
/// `changed` the nets whose metal changed and `dirty` the rectangles to check again.
#[allow(clippy::too_many_arguments, reason = "the state of one rip-up")]
fn rip_edit(
    kit: &Kit<'_>,
    input: &DetailedInput,
    engine: &mut Engine,
    store: &mut [NetGeom],
    (wire_dbu, n_vias): (&mut u64, &mut u64),
    (changed, dirty): (&mut Vec<u32>, &mut Vec<Rect>),
    plans: &mut [Vec<RipPlan>],
    rects: &[Rect],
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
            // A net is in one window of a colour (`one_window_per_net`), so no window of the
            // colour changed its metal before.
            debug_assert!(live, "a plan reads the metal of its net as it is");
            let id = input.nets[p.net as usize].id;
            let g = &mut store[p.net as usize];
            remove.extend_from_slice(&p.remove_wires);
            take_ids(&mut g.wires, &p.remove_wires, |w| {
                *wire_dbu -= wire_len(&w.0);
            });
            take_ids(&mut g.vias, &p.remove_vias, |v| {
                *n_vias -= 1;
                let n = input.vias[v.0.via as usize].pieces.len() as u32;
                remove.extend(v.1..v.1 + n);
            });
            for w in &p.keep {
                add.push(wire_shape(kit, w, id));
            }
        }
        dirty.push(rects[wi]);
        if per_window {
            let (ids, d, _) = engine.edit_rects(&remove, &add);
            new_ids.extend(ids);
            dirty.extend(d);
            remove.clear();
            add.clear();
        }
    }
    // One edit for the colour: the new shapes are numbered in window order, as the edits one
    // after the other number them.
    let (ids, d, _) = engine.edit_rects(&remove, &add);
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
                    *wire_dbu += wire_len(w);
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

/// The key of a place of markers: library layer and rectangle.
type MarkKey = (u16, Rect);

/// Adds the violations of an iteration (`adds`: place and price) to the `history` (sorted by
/// place, `step` per violation) and returns the markers: every place of the history, at its
/// history plus the prices of the violations there, in the order of the places. One sort of the
/// new violations and one pass over the history, which every marker is made from.
fn merge_markers(
    history: &mut Vec<(MarkKey, u64)>,
    mut adds: Vec<(MarkKey, u64)>,
    step: u64,
) -> Vec<Marker> {
    sc_kernel::sort_by_key(&mut adds, |a| a.0);
    let old = std::mem::take(history);
    let mut markers: Vec<Marker> = Vec::with_capacity(old.len() + adds.len());
    history.reserve(old.len() + adds.len());
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < adds.len() {
        let key = match (old.get(i), adds.get(j)) {
            (Some(a), Some(b)) => a.0.min(b.0),
            (Some(a), None) => a.0,
            (None, Some(b)) => b.0,
            (None, None) => break,
        };
        let mut h = 0u64;
        if i < old.len() && old[i].0 == key {
            h = old[i].1;
            i += 1;
        }
        let (mut price, mut n) = (0u64, 0u64);
        while j < adds.len() && adds[j].0 == key {
            price += adds[j].1;
            n += 1;
            j += 1;
        }
        h += step * n;
        history.push((key, h));
        markers.push((key.0, key.1, ((h + price) as f64).min(PRICE_CAP) as u64));
    }
    markers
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
    use super::{Prices, prices_at};
    use sc_core::geom::{Point, Rect};
    use sc_drc::{Owner, Rule, Tech, Violation};

    use super::super::graph::{Kit, LayerInfo, PairVia};
    use super::super::{
        DetailedInput, DetailedNet, DetailedOptions, RoutedNet, RoutedVia, RoutedWire, Terminal,
    };
    use std::collections::BTreeMap;

    use super::super::window::Term;
    use super::super::window::{PieceRoute, grown, mark_route, touches};
    use super::{
        MarkKey, Marker, MarkerIndex, NetGeom, PRICE_CAP, Pins, RipPlan, TileIndex, Violations,
        Wanted, cell_of, groups_of, holds, meets, merge_markers, offered, one_window_per_net,
        plan_of, take_ids, windows_of,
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
            need: 0,
            along_pitch: 200,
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
            vias: vec![AccessVia {
                name: "v12".to_owned(),
                default: true,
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
            ends: false,
            hops: true,
            ww: crate::detailed::graph::WrongWay::default(),
            extent: 0,
        };
        f(&kit)
    }

    fn wire(layer: u8, a: Point, b: Point) -> RoutedWire {
        RoutedWire { layer, a, b }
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
            ..Term::default()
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
    fn the_violation_list_after_a_change_equals_the_list_made_again_with_the_ages_of_a_map() {
        let mut st = 9u64;
        // Regions that share violations (one on the edge of two), lists that change in rounds.
        let mut by_tile: Vec<Vec<Violation>> = (0..8)
            .map(|_| {
                (0..lcg(&mut st, 12))
                    .map(|_| pool_violation(lcg(&mut st, 20)))
                    .collect()
            })
            .collect();
        let mut cur = Violations::new(&by_tile, 1);
        // The ages as a map of the last list keeps them: seen in a row, by iteration.
        let mut seen: BTreeMap<Violation, u32> = BTreeMap::new();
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
            // The list of iteration `k` and the ages of the map.
            let mut now: BTreeMap<Violation, u32> = BTreeMap::new();
            for v in &cur.list {
                now.insert(*v, seen.get(v).copied().unwrap_or(0) + 1);
            }
            seen = now;
            // The ages in the list: iteration `k` less the count of the map, plus one.
            for (v, since) in cur.list.iter().zip(&cur.since) {
                assert_eq!(*since, k + 1 - seen[v], "iteration {k} {v:?}");
            }
            cur.replace(
                again.iter().flat_map(|&t| by_tile[t].iter()),
                fresh.iter().flatten(),
                k + 1,
            );
            for (t, v) in again.into_iter().zip(fresh) {
                by_tile[t] = v;
            }
            // Equal to the list made again from every region.
            let whole = Violations::new(&by_tile, 0);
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
                    (0, rect(x, y, (x + w).min(20_000), (y + h).min(20_000)), 7)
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
            let ix = MarkerIndex::new(kit, markers.clone());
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
                MarkerIndex::new(kit, Vec::new()).of(nx, (0, 0), (9, 9)),
                Vec::<u32>::new()
            );
        });
    }

    #[test]
    fn the_markers_of_the_merge_equal_the_maps_they_replace() {
        let mut st = 3u64;
        let mut history: Vec<(MarkKey, u64)> = Vec::new();
        let mut reference: BTreeMap<MarkKey, u64> = BTreeMap::new();
        for _ in 0..12 {
            let adds: Vec<(MarkKey, u64)> = (0..lcg(&mut st, 40))
                .map(|_| {
                    let (x, y) = (lcg(&mut st, 6) as i32, lcg(&mut st, 6) as i32);
                    (
                        (lcg(&mut st, 3) as u16, rect(x, y, x + 1, y + 2)),
                        lcg(&mut st, 1000),
                    )
                })
                .collect();
            let mut merged: BTreeMap<MarkKey, u64> = BTreeMap::new();
            for (k, p) in &adds {
                *merged.entry(*k).or_default() += p;
                *reference.entry(*k).or_default() += 32;
            }
            for (k, h) in &reference {
                *merged.entry(*k).or_default() += h;
            }
            let want: Vec<Marker> = merged
                .into_iter()
                .map(|((l, r), p)| (l, r, (p as f64).min(PRICE_CAP) as u64))
                .collect();
            assert_eq!(merge_markers(&mut history, adds, 32), want);
            assert_eq!(
                history,
                reference.iter().map(|(k, h)| (*k, *h)).collect::<Vec<_>>()
            );
        }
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

    #[test]
    fn a_rebuilt_engine_keeps_the_live_shapes_in_order_and_maps_them() {
        use sc_drc::{Class, Engine, Scope, Shape};
        let s = |x: i32, n: u32| Shape {
            layer: 0,
            owner: Owner::Net(n),
            rect: rect(x, 0, x + 100, 100),
            class: Class::Routed,
        };
        let tech = Tech::new(&[], &[], 1000, 1).0;
        let (mut e, _) =
            Engine::build(tech, vec![s(0, 1), s(1000, 2), s(2000, 3)], Scope::Routed).unwrap();
        assert_eq!(e.live_shapes, 3);
        let (added, _, _) = e.edit(&[1, 1], &[s(3000, 4)]);
        assert_eq!(added, [3]);
        // Three built, one taken out (twice named) and one put in; the count is the live flags.
        assert_eq!(e.live_shapes, 3);
        assert_eq!(e.live_shapes, e.shape_alive.iter().filter(|a| **a).count());
        let (n, map) = super::rebuild(&e).unwrap();
        assert_eq!(n.live_shapes, 3);
        assert_eq!(map, [0, u32::MAX, 1, 2]);
        assert_eq!(n.shapes, [s(0, 1), s(2000, 3), s(3000, 4)]);
        assert_eq!(
            n.check_region(rect(-10_000, -10_000, 10_000, 10_000)),
            e.check_region(rect(-10_000, -10_000, 10_000, 10_000))
        );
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

    /// A net that only has metal in the window, one that owns a violation, one that starts empty.
    fn metal(net: u32) -> Wanted {
        (net, false, false)
    }
    fn owning(net: u32) -> Wanted {
        (net, true, true)
    }
    fn empty(net: u32) -> Wanted {
        (net, false, true)
    }
    fn nets(plans: &[Vec<Wanted>]) -> Vec<Vec<u32>> {
        plans
            .iter()
            .map(|ps| ps.iter().map(|p| p.0).collect())
            .collect()
    }

    #[test]
    fn a_net_is_ripped_in_the_first_window_of_a_colour_only() {
        // Net 7 has metal in windows 0, 1 and 2, net 8 in windows 1 and 2.
        let mut plans = vec![
            vec![metal(7)],
            vec![metal(7), metal(8)],
            vec![metal(7), metal(8), metal(9)],
        ];
        let mut claimed = vec![false; 10];
        one_window_per_net(&mut plans, &mut claimed, 0);
        assert_eq!(nets(&plans), [vec![7], vec![8], vec![9]]);
        assert!(claimed.iter().all(|c| !c), "the claims are cleared");
    }

    #[test]
    fn a_net_goes_to_the_window_where_it_owns_a_violation_and_no_window_keeps_it_for_good() {
        let mut claimed = vec![false; 10];
        // Net 7 only has metal next to a violation of window 0 and owns one in window 1.
        let mut plans = vec![vec![metal(7)], vec![owning(7)]];
        one_window_per_net(&mut plans, &mut claimed, 0);
        assert_eq!(nets(&plans), [vec![], vec![7]]);
        // Net 7 owns a violation in both: the start window moves with the iteration.
        for (start, want) in [
            (0, [vec![7], vec![]]),
            (1, [vec![], vec![7]]),
            (2, [vec![7], vec![]]),
        ] {
            let mut plans = vec![vec![owning(7)], vec![owning(7)]];
            one_window_per_net(&mut plans, &mut claimed, start);
            assert_eq!(nets(&plans), want, "start {start}");
        }
        assert!(claimed.iter().all(|c| !c));
    }

    #[test]
    fn a_net_goes_to_the_window_where_it_owns_a_violation_then_where_it_starts_empty() {
        let mut claimed = vec![false; 10];
        // Net 7: metal only in window 0, empty start in window 1, owner in window 2.
        // Net 8: metal only in window 0, empty start in window 1.
        let mut plans = vec![
            vec![metal(7), metal(8)],
            vec![empty(7), empty(8)],
            vec![owning(7)],
        ];
        one_window_per_net(&mut plans, &mut claimed, 0);
        assert_eq!(nets(&plans), [vec![], vec![8], vec![7]]);
        assert!(claimed.iter().all(|c| !c));
    }

    #[test]
    fn a_net_named_by_a_window_it_does_not_meet_is_claimed_by_the_window_that_has_its_metal() {
        // Net 7 owns a violation in window A, but its wire lies half a width above A: `ripped_of`
        // names it by the polygon, `plan_of` needs the centre line inside. It has a wire in B.
        let (a, b) = (rect(0, 0, 1000, 1000), rect(0, 1010, 1000, 2000));
        let wire = RoutedWire {
            layer: 0,
            a: at(0, 1050),
            b: at(900, 1050),
        };
        let g = NetGeom {
            wires: vec![(wire, 0)],
            vias: Vec::new(),
        };
        assert!(!meets(&g, a) && meets(&g, b));
        // A wire that only touches the window is no metal in it either.
        let touch = NetGeom {
            wires: vec![(
                RoutedWire {
                    layer: 0,
                    a: at(1000, 500),
                    b: at(1500, 500),
                },
                0,
            )],
            vias: Vec::new(),
        };
        assert!(!meets(&touch, a));
        let mut wanted = vec![vec![owning(7)], vec![metal(7)]];
        for (w, r) in wanted.iter_mut().zip([a, b]) {
            w.retain(|x| meets(&g, r) || x.0 != 7);
        }
        one_window_per_net(&mut wanted, &mut [false; 10], 0);
        assert_eq!(nets(&wanted), [vec![], vec![7]]);
    }

    /// Options with every price 1 and no growth (the fixed-shape multiple is the knob default).
    fn base_options() -> DetailedOptions {
        DetailedOptions {
            window_cost: 1,
            window_min: 1,
            margin: 0,
            via_cost: 1,
            short_cost: 1,
            spacing_cost: 1,
            gap_cost: 1,
            outside_guide: 0,
            min_area_cost: 0,
            wrong_way_factor: 0,
            wrong_way_every: 10,
            wrong_way_near: 2,
            access_points: true,
            access_cost: 0,
            repair_access: false,
            line_ends: true,
            gap_hops: false,
            iterations: 7,
            patience: 1,
            stall_fraction: 0.0,
            repair_window: 3,
            repair_margin: 2,
            inner: 1,
            first_inner: 0,
            stuck: 1,
            marker: [1; 4],
            growth: [1.0; 4],
            history_step: 0,
            endgame: false,
            endgame_patience: 2,
            endgame_fraction: 0.1,
            endgame_window: 3,
            endgame_inner: 8,
            endgame_fixed: u32::try_from(crate::knobs::RouteDetailedKnobs::default().endgame_fixed)
                .unwrap(),
            endgame_rounds: 4,
            endgame_fade: 0.02,
            endgame_floor: 0.0,
            marker_decay: 0.95,
        }
    }

    #[test]
    fn the_price_of_a_notch_inside_a_path_grows_with_the_iteration_like_a_spacing_price() {
        let o = DetailedOptions {
            spacing_cost: 16,
            gap_cost: 128,
            growth: [1.25; 4],
            ..base_options()
        };
        // Twice the spacing price of the iteration: 2 * 16 * 16 in the first, then 1.25 per
        // iteration.
        assert_eq!(prices_at(&o, 1, false).hop, 2 * 16 * 16);
        assert_eq!(
            prices_at(&o, 1, false).hop,
            2 * prices_at(&o, 1, false).space
        );
        assert_eq!(
            prices_at(&o, 5, false).hop,
            2 * prices_at(&o, 5, false).space
        );
        assert!(prices_at(&o, 5, false).hop > prices_at(&o, 1, false).hop * 2);
        // The same price in a first pass (`Prices::of`).
        assert_eq!(Prices::of(&o).hop, prices_at(&o, 1, false).hop);
    }

    #[test]
    fn the_window_offsets_run_through_every_value_and_a_level_grows_the_window() {
        let o = base_options();
        let v = [short(10_100, 10_100)];
        let mut lows = Vec::new();
        with_kit(|kit| {
            for k in 1..=3 {
                let w = windows_of(kit, &o, k, &v, &[0]);
                assert_eq!(w.len(), 1);
                assert!(w[0].lo.0 <= 5 && w[0].hi.0 >= 5, "{w:?}");
                assert_eq!(w[0].hi.0 - w[0].lo.0, 2);
                lows.push(w[0].lo.0);
            }
            lows.sort_unstable();
            assert_eq!(lows, [3, 4, 5]);
            let w = windows_of(kit, &o, 1, &v, &[1]);
            assert_eq!((w[0].lo, w[0].hi, w[0].level), ((1, 1), (7, 7), 1));
        });
    }

    #[test]
    fn the_pad_of_an_access_via_is_the_nets_metal_in_the_marks_of_the_repair() {
        use super::super::graph::{LayerUse, WindowGraph};
        let marked = || {
            with_kit(|kit| {
                let i = input();
                let t = Terminal {
                    at: at(900, 500),
                    layer: 0,
                    via: Some(0),
                };
                let uses: Vec<LayerUse> = (0..2)
                    .map(|_| LayerUse {
                        used: vec![true],
                        forced: Vec::new(),
                        coords: Vec::new(),
                    })
                    .collect();
                let mut g = WindowGraph::build(kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
                let near = rect(0, 0, 2000, 2000);
                super::mark_own_pads(&mut g, kit, &i, 9, near, &[(0, t)]);
                g.marks.wire_short.iter().filter(|&&m| m == 9).count()
            })
        };
        assert!(marked() > 0, "the pad of the pin is not marked");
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
                        used: vec![true],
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
                        gap: 0,
                        fixed: 1,
                        hop: 0,
                        min_area: 0,
                        outside: 0,
                        across: 0,
                        access: 0,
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
                    m.via_gap.clone(),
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

    mod edits {
        use sc_db::library::{Direction, Layer, LayerKind, LayerRules};
        use sc_drc::{Class, Engine, Owner, Rule, Scope, Shape, Tech, Violation};

        use super::{at, rect};
        use crate::detailed::repair::{
            edit_with_parts, in_parts, layers_of, now_in, parts_of, try_edit,
        };

        fn tech() -> Tech {
            let l = |name: &str, kind, direction| Layer {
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
            }
        }

        const WIN: sc_core::geom::Rect = sc_core::geom::Rect {
            lo: sc_core::geom::Point {
                x: -100_000,
                y: -100_000,
            },
            hi: sc_core::geom::Point {
                x: 100_000,
                y: 100_000,
            },
        };

        fn live(e: &Engine, ids: &[u32]) -> Vec<sc_core::geom::Rect> {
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
        fn a_part_of_a_neighbour_layer_is_grown_by_the_halo_of_that_layer() {
            let t = tech();
            // The cut layer has a wider halo than m1: a shape of m1 is checked on the cut layer
            // over the halo of the cut layer.
            let mut rules = vec![LayerRules::default(); 3];
            rules[0].spacing.push(sc_db::library::Spacing {
                min: 50,
                rule: sc_db::library::SpacingRule::Plain,
            });
            rules[1].spacing.push(sc_db::library::Spacing {
                min: 300,
                rule: sc_db::library::SpacingRule::Cut {
                    center_to_center: false,
                    same_net: false,
                    kind: sc_db::library::CutSpacing::Plain,
                },
            });
            let layers: Vec<Layer> = t
                .layers
                .iter()
                .map(|x| Layer {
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

        fn rects_of(e: &Engine) -> Vec<sc_core::geom::Rect> {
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
mod endgame_tests {
    use super::tests::{short, with_kit};
    use super::*;

    pub(super) fn options(endgame: bool) -> DetailedOptions {
        DetailedOptions {
            endgame,
            endgame_patience: 2,
            endgame_fraction: 0.10,
            endgame_window: 3,
            endgame_inner: 8,
            endgame_fixed: u32::try_from(crate::knobs::RouteDetailedKnobs::default().endgame_fixed)
                .unwrap(),
            endgame_rounds: 4,
            endgame_fade: 0.02,
            endgame_floor: 0.0,
            marker_decay: 0.5,
            repair_window: 7,
            inner: 4,
            patience: 3,
            stall_fraction: 0.05,
            window_cost: 1,
            window_min: 1,
            margin: 0,
            via_cost: 1,
            short_cost: 1,
            spacing_cost: 1,
            gap_cost: 1,
            outside_guide: 0,
            min_area_cost: 0,
            wrong_way_factor: 0,
            wrong_way_every: 10,
            wrong_way_near: 2,
            access_points: true,
            access_cost: 0,
            repair_access: false,
            line_ends: true,
            gap_hops: false,
            iterations: 7,
            repair_margin: 2,
            first_inner: 0,
            stuck: 1,
            marker: [1; 4],
            growth: [1.0; 4],
            history_step: 0,
        }
    }

    /// Runs the phase and stop rules over a trace the way the loop does: the iteration at which
    /// the end game starts and the one at which the repair stops.
    fn run(trace: &[i128], o: &DetailedOptions) -> (Option<usize>, Option<usize>) {
        let mut phase = Phase::search(o);
        let (mut at, mut phase_k, mut switched) = (0usize, 0u32, None);
        let mut best = (trace[0], 0u32);
        for k in 1..trace.len() {
            if trace[k] < best.0 {
                best = (trace[k], k as u32);
            }
            match next_step(o, &phase, &trace[..=k], &[], at, best.1, phase_k, k as u32) {
                Next::Go => {}
                Next::Switch => {
                    phase = Phase::clash(o);
                    (at, phase_k, switched) = (k, k as u32, Some(k));
                }
                Next::Stop(_) => return (switched, Some(k)),
            }
        }
        (switched, None)
    }

    #[test]
    fn the_phase_changes_when_the_count_stalls_and_not_before() {
        let o = options(true);
        let ph = Phase::search(&o);
        // 100 to 60 to 40 falls 33 % over two iterations: no stall.
        assert!(!switches(&o, &ph, &[100, 60, 40], 0));
        // 100 to 98 to 96 falls 4 %: a stall.
        assert!(switches(&o, &ph, &[100, 98, 96], 0));
        // Too short a trace is no stall.
        assert!(!switches(&o, &ph, &[100, 99], 0));
        // Off, or already in the end game, never switches.
        assert!(!switches(&options(false), &ph, &[100, 99, 98], 0));
        assert!(!switches(&o, &Phase::clash(&o), &[100, 99, 98], 0));
        // The search and the clash differ in what the plan says.
        let c = Phase::clash(&o);
        assert_eq!(
            (c.scope, c.accept, c.side, c.inner),
            (Scope::All, Accept::KeepBest, 3, 8)
        );
        assert_eq!(
            (ph.scope, ph.accept, ph.side, ph.inner),
            (Scope::Owners, Accept::NoWorse, 7, 4)
        );
    }

    #[test]
    fn a_stall_first_changes_the_phase_and_the_fade_of_the_end_game_stops() {
        let o = options(true);
        // Falls, flat from iteration 3 (the first stall at 4), the end game falls, then fades.
        let trace = [100, 50, 40, 40, 40, 40, 30, 20, 15, 15, 15, 15, 15];
        let (switched, stopped) = run(&trace, &o);
        assert_eq!(switched, Some(4));
        // The end game improves to iteration 8 and nothing is new after it: four rounds later.
        assert_eq!(stopped, Some(12));
        // With the end game off the first stall stops.
        let (switched, stopped) = run(&trace, &options(false));
        assert_eq!((switched, stopped), (None, Some(5)));
        // A slow fall that still sets a new best every round does not stop at once, one that
        // fell by under the fade over the rounds does.
        let slow = [100, 80, 80, 80, 79, 78, 77, 76, 75, 74, 73, 72, 71];
        let mut o2 = options(true);
        o2.endgame_fade = 0.0;
        assert_eq!(run(&slow, &o2).1, None);
        o2.endgame_fade = 0.1;
        assert!(run(&slow, &o2).1.is_some());
    }

    #[test]
    fn a_joined_part_keeps_a_gcell_of_clip_on_every_side() {
        let mut o = options(true);
        o.endgame_window = 5;
        let ph = Phase::clash(&o);
        with_kit(|kit| {
            // Different nets so the clusters do not join. Cells 5 and 9 (five wide) fit a clip of
            // five, which would leave the violation in cell 9 on the clip edge; they stay apart.
            // Cells 5 and 7 join, and every violation has a GCell of clip on each side.
            let at = |x: i32, a: u32, b: u32| {
                let mut v = short(x, 10_100);
                v.owners = [Some(Owner::Net(a)), Some(Owner::Net(b))];
                v
            };
            let w = clash_windows(kit, &ph, &[at(10_100, 1, 2), at(18_100, 8, 9)]);
            assert_eq!(w.len(), 2, "{w:?}");
            let v = [at(10_100, 1, 2), at(14_100, 8, 9)];
            let w = clash_windows(kit, &ph, &v);
            assert_eq!(w.len(), 1, "{w:?}");
            let cx = |x: i32| usize::from(cell_of(kit.xs, x));
            for x in [10_100, 14_100] {
                assert!(
                    usize::from(w[0].lo.0) < cx(x) && cx(x) < usize::from(w[0].hi.0),
                    "{w:?}"
                );
            }
        });
    }

    #[test]
    fn clips_that_overlap_but_do_not_fit_one_clip_stay_two() {
        let mut o = options(true);
        o.endgame_window = 5;
        let ph = Phase::clash(&o);
        with_kit(|kit| {
            // Net pairs (1, 2) in cells 5 and 6 form one cluster, (8, 9) in cells 7 and 8
            // another; their clips (five wide) overlap in cell 6, but the four cells of both
            // do not fit one clip, so they stay two and every violation is in one of them.
            let at = |x: i32, a: u32, b: u32| {
                let mut v = short(x, 10_100);
                v.owners = [Some(Owner::Net(a)), Some(Owner::Net(b))];
                v
            };
            let v = [
                at(10_100, 1, 2),
                at(12_100, 1, 2),
                at(14_100, 8, 9),
                at(16_100, 8, 9),
            ];
            let w = clash_windows(kit, &ph, &v);
            assert_eq!(w.len(), 2, "{w:?}");
            assert_eq!(
                (w[0].viols.clone(), w[1].viols.clone()),
                (vec![0, 1], vec![2, 3])
            );
            assert!(w[0].hi.0 >= w[1].lo.0, "the clips overlap: {w:?}");
        });
    }

    #[test]
    fn the_end_game_counts_its_own_fewest_and_not_the_best_of_the_search() {
        let mut o = options(true);
        o.endgame_rounds = 4;
        let c = Phase::clash(&o);
        // The search had 100 at iteration 1, rose to 130 and switched at iteration 3; the end
        // game falls 120, 110, 101 and is not stale although it is above 100.
        let t = [200, 100, 130, 130, 120, 110, 101];
        assert_eq!(phase_best(&t, 3), 6);
        assert_eq!(next_step(&o, &c, &t, &[], 3, 1, 3, 6), Next::Go);
        // Its stale count (iterations since its own fewest) starts again at every new fewest.
        assert_eq!(6u32.saturating_sub(phase_best(&t, 3)), 0);
        let flat = [200, 100, 130, 130, 120, 120, 120, 120, 120];
        assert_eq!(phase_best(&flat, 3), 4);
        assert_eq!(
            next_step(&o, &c, &flat, &[], 3, 1, 3, 8),
            Next::Stop(RepairStop::Faded)
        );
        assert_eq!(next_step(&o, &c, &flat[..8], &[], 3, 1, 3, 7), Next::Go);
        // The first of equal counts, and never a state before the phase.
        assert_eq!(phase_best(&[5, 9, 9, 9], 1), 1);
    }

    #[test]
    fn the_rate_is_the_fall_of_the_fewest_over_the_pops_of_the_last_two_iterations() {
        // The end game began at index 2 (800, the last state of the search). Over the last two
        // iterations the fewest of the end game itself fell from 710 to 640 in 10 + 20 million
        // pops.
        let t = [900, 850, 800, 710, 700, 640];
        let b = [0, 5_000_000, 5_000_000, 10_000_000, 10_000_000, 20_000_000];
        let r = removed_per_mpop(&t, &b, 2).unwrap();
        assert!((r - 70.0 / 30.0).abs() < 1e-9, "{r}");
        // The phase needs a state of its own before the last two iterations.
        assert_eq!(removed_per_mpop(&t[..5], &b[..5], 2), None);
        // A rise is no gain: no rate, the fade rule decides.
        assert_eq!(
            removed_per_mpop(&[900, 800, 700, 750, 760, 770], &b, 1),
            None
        );
        // No pops, no rate.
        assert_eq!(removed_per_mpop(&t, &[0; 6], 2), None);
        // A trace and a pops list of different lengths give none.
        assert_eq!(removed_per_mpop(&t, &b[..5], 2), None);
    }

    #[test]
    fn the_state_the_search_ended_at_is_no_gain_of_the_end_game() {
        // The search ended at 130; the end game, with its prices at their base, goes 140, 135,
        // 134. Against the 130 it removed nothing; against its own first state it removed 6.
        let t = [200, 130, 140, 135, 134];
        let b = [0, 9_000_000, 9_000_000, 9_000_000, 9_000_000];
        let r = removed_per_mpop(&t, &b, 1).unwrap();
        assert!((r - 6.0 / 18.0).abs() < 1e-9, "{r}");
        // Two iterations in: no state of the end game before them, no rate.
        assert_eq!(removed_per_mpop(&t[..4], &b[..4], 1), None);
    }

    #[test]
    fn a_stretch_without_gain_is_the_fades_and_not_the_floors() {
        let mut o = options(true);
        o.endgame_rounds = 4;
        o.endgame_fade = 0.02;
        o.endgame_floor = 1.0;
        let c = Phase::clash(&o);
        // The search ended at 130, the end game goes 140 then 135: the fade rule has not waited
        // its rounds, and the floor has nothing removed to rate.
        let t = [200, 130, 140, 135];
        let b = [0, 9_000_000, 9_000_000, 9_000_000];
        assert_eq!(next_step(&o, &c, &t, &b, 1, 1, 1, 3), Next::Go);
        // Four iterations that never fall below the first state of the search: the fade ends
        // it, not the floor.
        let t = [200, 130, 140, 141, 142, 143];
        let b = [0, 9_000_000, 9_000_000, 9_000_000, 9_000_000, 9_000_000];
        assert_eq!(
            next_step(&o, &c, &t, &b, 1, 1, 1, 5),
            Next::Stop(RepairStop::Faded)
        );
    }

    #[test]
    fn the_end_game_stops_by_rate_below_the_floor_and_only_there() {
        let mut o = options(true);
        o.endgame_rounds = 100;
        o.endgame_fade = 0.0;
        let c = Phase::clash(&o);
        // 710 to 640 in 30 million pops: 2.33 per million.
        let t = [900, 850, 800, 710, 700, 640];
        let b = [0, 5_000_000, 5_000_000, 10_000_000, 10_000_000, 20_000_000];
        o.endgame_floor = 2.0;
        assert_eq!(next_step(&o, &c, &t, &b, 2, 5, 2, 5), Next::Go);
        o.endgame_floor = 2.5;
        assert_eq!(
            next_step(&o, &c, &t, &b, 2, 5, 2, 5),
            Next::Stop(RepairStop::Rate)
        );
        // Off at 0.
        o.endgame_floor = 0.0;
        assert_eq!(next_step(&o, &c, &t, &b, 2, 5, 2, 5), Next::Go);
        // The search never stops by rate.
        o.endgame_floor = 1e9;
        let ph = Phase::search(&o);
        let steep = [1000, 800, 600, 400, 200, 100];
        assert_eq!(next_step(&o, &ph, &steep, &b, 0, 5, 0, 5), Next::Go);
        // Too few iterations of the end game: no rate yet.
        assert_eq!(next_step(&o, &c, &t[..5], &b[..5], 2, 4, 2, 4), Next::Go);
    }

    #[test]
    fn the_search_stall_of_the_stop_rules_switches_when_the_end_game_is_on() {
        // The rules of the stop fire before the switch rule (a fraction of 0 never switches), and
        // with the end game on they still only change the phase.
        let mut o = options(true);
        o.endgame_fraction = 0.0;
        let ph = Phase::search(&o);
        let t = [100, 100, 100, 100];
        assert_eq!(next_step(&o, &ph, &t, &[], 0, 0, 0, 3), Next::Switch);
        o.endgame = false;
        assert_eq!(
            next_step(&o, &ph, &t, &[], 0, 0, 0, 3),
            Next::Stop(RepairStop::Patience)
        );
        // In the end game the same trace stops by its own rounds, not by `patience`.
        let o = options(true);
        let c = Phase::clash(&o);
        assert_eq!(
            next_step(&o, &c, &[100, 90, 80, 70], &[], 0, 3, 0, 3),
            Next::Go
        );
        assert_eq!(
            next_step(&o, &c, &[100, 90, 80, 80, 80, 80, 80], &[], 0, 2, 0, 6),
            Next::Stop(RepairStop::Faded)
        );
    }

    #[test]
    fn clips_of_overlapping_areas_join_when_they_fit_one_clip() {
        let mut o = options(true);
        o.endgame_window = 5;
        let ph = Phase::clash(&o);
        with_kit(|kit| {
            // Different nets so the clusters do not join; their 5 wide clips overlap and the two
            // violations fit one part (cells 5 and 6, at most three wide): one clip. Cells 5 and 8
            // do not fit: two.
            let mut a = short(10_100, 10_100);
            a.owners = [Some(Owner::Net(1)), Some(Owner::Net(2))];
            let mut b = short(12_100, 10_100);
            b.owners = [Some(Owner::Net(8)), Some(Owner::Net(9))];
            let mut c = short(16_100, 10_100);
            c.owners = [Some(Owner::Net(6)), Some(Owner::Net(7))];
            let w = clash_windows(kit, &ph, &[a, b]);
            assert_eq!(w.len(), 1, "{w:?}");
            assert_eq!(w[0].viols, [0, 1]);
            let w = clash_windows(kit, &ph, &[a, c]);
            assert_eq!(w.len(), 2, "{w:?}");
        });
    }

    #[test]
    fn clusters_join_violations_of_one_net_in_neighbouring_gcells_only() {
        let mut o = options(true);
        o.endgame_window = 5;
        let ph = Phase::clash(&o);
        with_kit(|kit| {
            // GCells are 2000 wide. Two violations of nets 1 and 2 in neighbouring cells join; a
            // third of the same nets four cells away does not.
            let v = [
                short(10_100, 10_100),
                short(12_100, 10_100),
                short(18_100, 10_100),
            ];
            let w = clash_windows(kit, &ph, &v);
            assert_eq!(w.len(), 2, "{w:?}");
            assert_eq!(w[0].viols, [0, 1]);
            assert_eq!(w[1].viols, [2]);
            // A neighbour of other nets is no cluster of it; it shares the clip, which both fit.
            let mut other = short(12_100, 10_100);
            other.owners = [Some(Owner::Net(8)), Some(Owner::Net(9))];
            let w = clash_windows(kit, &ph, &[short(10_100, 10_100), other]);
            assert_eq!(w.len(), 1);
            let mut far = short(16_100, 10_100);
            far.owners = [Some(Owner::Net(8)), Some(Owner::Net(9))];
            let w = clash_windows(kit, &ph, &[short(10_100, 10_100), far]);
            assert_eq!(w.len(), 2);
            // The clip is centred and the side wide.
            let w = clash_windows(kit, &ph, &[short(10_100, 10_100)]);
            assert_eq!((w[0].lo, w[0].hi), ((3, 3), (7, 7)));
            let wide = [
                short(2_100, 10_100),
                short(4_100, 10_100),
                short(6_100, 10_100),
                short(8_100, 10_100),
                short(10_100, 10_100),
                short(12_100, 10_100),
                short(14_100, 10_100),
                short(16_100, 10_100),
            ];
            // Eight violations in a row, a clip is five wide and a part three: the cluster is
            // cut, every violation is in one clip and no clip is wider than five.
            let w = clash_windows(kit, &ph, &wide);
            assert!(w.len() >= 3, "{w:?}");
            assert!(w.iter().all(|x| x.hi.0 - x.lo.0 + 1 == 5), "{w:?}");
            let mut all: Vec<u32> = w.iter().flat_map(|x| x.viols.iter().copied()).collect();
            all.sort_unstable();
            assert_eq!(all, (0..8).collect::<Vec<u32>>());
        });
    }

    #[test]
    fn a_clip_that_keeps_every_reroute_returns_its_best_state_not_its_last() {
        let mut best: Best<&str> = Best::new(6, false);
        // Not below the start: nothing kept.
        best.offer(6, || "equal");
        assert_eq!(best.snap, None);
        best.offer(5, || "five");
        best.offer(7, || "seven");
        best.offer(3, || "three");
        best.offer(4, || "four");
        best.offer(3, || "three again");
        assert_eq!((best.count, best.snap), (3, Some("three")));
    }

    #[test]
    fn the_end_game_has_an_empty_start_and_the_search_has_not() {
        let o = options(true);
        assert!(Phase::clash(&o).empty);
        assert!(!Phase::search(&o).empty);
        // Members that start empty are not placed; the others, and a member that is not live,
        // always are.
        assert_eq!(
            initial_placed(&[true, true, false], &[true, false, true]),
            [false, true, true]
        );
    }

    #[test]
    fn an_end_game_marker_is_four_times_the_scheduled_price_of_the_shape_it_marks() {
        let o = DetailedOptions {
            short_cost: 5,
            spacing_cost: 3,
            min_area_cost: 2,
            marker: [100, 100, 100, 100],
            growth: [2.0, 1.5, 3.0, 2.0],
            ..options(true)
        };
        let (search, clash) = (Phase::search(&o), Phase::clash(&o));
        for k in [1, 2, 5] {
            // The search keeps the start price of the group, growing from it.
            assert_eq!(marker_at(&o, &search, 0, k), scheduled(100, 2.0, k));
            // The end game follows the prices the search of the same iteration pays: a short, a
            // spacing, and the line-end groups at the spacing price.
            let p = prices_at(&o, k, true);
            assert_eq!(
                marker_at(&o, &clash, 0, k),
                4 * scheduled(o.short_cost, o.growth[0], k),
                "short at {k}"
            );
            // A conflict costs the same whatever its kind in the end game.
            assert_eq!(p.short, p.space, "short step at {k}");
            assert_eq!(marker_at(&o, &clash, 1, k), 4 * p.space, "spacing at {k}");
            assert_eq!(marker_at(&o, &clash, 2, k), 4 * p.space, "line end at {k}");
        }
        // The one-shape group grows from four times the minimum-area price.
        assert_eq!(marker_at(&o, &clash, 3, 1), 4 * 2 * 16);
        assert_eq!(marker_at(&o, &clash, 3, 3), 4 * 2 * 16 * 4);
    }

    #[test]
    fn a_shape_that_cannot_move_costs_the_knobs_multiple_in_the_end_game_only() {
        let o = DetailedOptions {
            endgame_fixed: 10,
            ..options(true)
        };
        assert!((1..=8).all(|k| prices_at(&o, k, true).fixed == 10));
        assert!((1..=8).all(|k| prices_at(&o, k, false).fixed == 1));
    }

    #[test]
    fn the_gap_price_grows_with_the_spacing_price_in_the_end_game_only() {
        let o = DetailedOptions {
            gap_cost: 8,
            spacing_cost: 3,
            growth: [1.0, 2.0, 1.0, 1.0],
            ..options(true)
        };
        assert_eq!(prices_at(&o, 1, true).gap, 8 * 16);
        assert_eq!(prices_at(&o, 4, true).gap, 8 * 16 * 8);
        assert_eq!(prices_at(&o, 4, true).space, 3 * 16 * 8);
        // The search keeps the price of the first pass.
        assert_eq!(prices_at(&o, 4, false).gap, 8 * 16);
    }

    #[test]
    fn a_price_grows_up_to_the_largest_marker_price() {
        let at = |k| scheduled(64, 1.25, k);
        assert!(at(60) > 1 << 26, "{}", at(60));
        assert!(at(61) > at(60));
        assert_eq!(scheduled(64, 1.25, 400), u64::from(u32::MAX));
    }

    #[test]
    fn a_price_decays_by_the_factor_and_one_keeps_it() {
        let mut e = Extra {
            wire: vec![100, 7, 0],
            via: vec![9, 64],
            across: vec![vec![10], Vec::new()],
        };
        decay(&mut e, 1.0);
        assert_eq!(
            (e.wire.clone(), e.via.clone()),
            (vec![100, 7, 0], vec![9, 64])
        );
        decay(&mut e, 0.5);
        // Half to even: 7 / 2 = 3.5 goes to 4, 9 / 2 = 4.5 goes to 4.
        assert_eq!(e.wire, [50, 4, 0]);
        assert_eq!(e.via, [4, 32]);
        assert_eq!(e.across, [vec![5], Vec::<u32>::new()]);
    }
}

#[cfg(test)]
mod stalled_tests {
    use super::stalled;

    /// The first iteration at which the rule stops a trace.
    fn stop_at(trace: &[i128], window: u32, fraction: f64) -> Option<usize> {
        (1..=trace.len())
            .find(|&n| stalled(&trace[..n], window, fraction))
            .map(|n| n - 1)
    }

    #[test]
    fn the_rule_compares_the_least_overflow_a_window_apart() {
        // 100 to 97 over two iterations is exactly 3 %, which is not less than 3 %.
        assert!(!stalled(&[100, 99, 97], 2, 0.03));
        assert!(stalled(&[100, 99, 98], 2, 0.03));
        // Before a whole window has passed, whatever the fall.
        assert!(!stalled(&[100, 100], 2, 0.03));
        assert!(!stalled(&[], 2, 0.03));
    }

    #[test]
    fn the_start_of_the_window_is_the_least_up_to_it() {
        // 50 is the least a window before the end; the rise to 90 does not make 49 a large fall.
        assert!(stalled(&[100, 50, 90, 49], 1, 0.03));
    }

    #[test]
    fn a_clean_state_is_no_stall_at_any_fraction() {
        assert!(!stalled(&[100, 0], 1, 1.0));
    }

    #[test]
    fn a_fraction_of_zero_never_stops() {
        assert!(!stalled(&[100, 100, 100], 2, 0.0));
    }

    #[test]
    fn a_rise_does_not_hide_a_stall() {
        // The rise after the best state does not count: the least overflow is what falls.
        assert_eq!(stop_at(&[100, 50, 49, 80, 90], 2, 0.03), Some(3));
    }

    #[test]
    fn the_rule_stops_a_flat_and_a_slowly_falling_trace_at_these_iterations() {
        // In 1000 um of overflow: the flat trace of a large design with most of it blocked.
        let flat = [
            21859, 22999, 21590, 21364, 21269, 21232, 21216, 21200, 21211,
        ];
        assert_eq!(stop_at(&flat, 5, 0.03), Some(5));
        assert_eq!(stop_at(&flat, 5, 0.01), Some(8));
        // In um: a trace that falls slowly to the end, with every net in regions; it keeps its
        // best state at 3 % and loses it at 5 %.
        let slow = [
            12744, 12047, 5275, 3162, 1999, 1432, 1114, 911, 841, 727, 756, 646, 599, 559, 548,
            523, 513, 508, 489, 474, 482, 497, 465, 474, 455, 440, 520, 669, 779, 851, 903,
        ];
        assert_eq!(stop_at(&slow, 5, 0.03), Some(30));
        assert_eq!(stop_at(&slow, 5, 0.05), Some(23));
    }
}

#[cfg(test)]
mod queue_tests {
    //! The queue of a clip on a hand-made world: layers `m1` (horizontal) and `m2` (vertical), a
    //! window of two `GCell`s 1200 DBU high, the tracks every 200 from 100.
    use std::sync::Arc;

    use sc_core::geom::{Point, Rect};
    use sc_db::library::{Direction, Layer, LayerKind, LayerRules};
    use sc_drc::{Class, Engine, Owner, Rule, Scope, Shape, Tech, Violation};

    use super::super::graph::{Kit, LayerInfo, LayerUse, PairVia, WindowGraph};
    use super::super::window::{Prices, Router, Search, Term, mark_engine};
    use super::super::{
        DetailedInput, DetailedNet, DetailedOptions, RoutedVia, RoutedWire, Terminal,
    };
    use super::{
        Member, Phase, RWin, Routed, Scope as Rip, Window, grown, ripped_of, run_queue, shapes_of,
    };
    use crate::access::{AccessVia, Piece};

    type Metal = (Vec<RoutedWire>, Vec<RoutedVia>);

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
            .push(sc_db::library::MinEnclosedArea {
                area_um2: 0.04,
                width: None,
            });
        Tech::new(&layers, &rules, 1000, 1).0
    }

    fn input(nets: Vec<DetailedNet>) -> DetailedInput {
        let p = |layer, r| Piece { layer, rect: r };
        DetailedInput {
            vias: vec![AccessVia {
                name: "v12".to_owned(),
                default: true,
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

    fn options() -> DetailedOptions {
        DetailedOptions {
            via_cost: 4,
            short_cost: 64,
            spacing_cost: 16,
            gap_cost: 16,
            min_area_cost: 8,
            outside_guide: 1,
            wrong_way_factor: 0,
            access_points: true,
            line_ends: true,
            repair_margin: 2,
            // No marker price in the search; an end-game clip prices its markers by the shape
            // prices (`marker_at`).
            marker: [0; 4],
            growth: [1.0; 4],
            marker_decay: 1.0,
            ..super::endgame_tests::options(true)
        }
    }

    /// A member of the queue: its terminals, its metal.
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
    }

    /// Runs the queue of a clip over `specs` with the fixed shapes `fixed`, counting over `area`.
    fn clip(specs: &[Spec], fixed: &[Shape], phase: &Phase, area: Rect) -> Clip {
        clip_in(
            specs,
            fixed,
            phase,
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
        phase: &Phase,
        area: Rect,
        empties: &[bool],
    ) -> Clip {
        clip_in(
            specs,
            fixed,
            phase,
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
        phase: &Phase,
        empties: &[bool],
        price: (u64, u64),
    ) -> Clip {
        let area = rect(0, 0, 4000, 1200);
        clip_in(specs, fixed, phase, area, area, empties, price)
    }

    /// The same with the clip's own rectangle `win_rect`.
    fn clip_in(
        specs: &[Spec],
        fixed: &[Shape],
        phase: &Phase,
        area: Rect,
        win_rect: Rect,
        empties: &[bool],
        price: (u64, u64),
    ) -> Clip {
        clip_with(tech(), specs, fixed, phase, area, win_rect, empties, price)
    }

    /// The same over the technology `tech`.
    #[allow(clippy::too_many_arguments, reason = "the inputs of a test clip")]
    fn clip_with(
        tech: Tech,
        specs: &[Spec],
        fixed: &[Shape],
        phase: &Phase,
        area: Rect,
        win_rect: Rect,
        empties: &[bool],
        (short, fixed_factor): (u64, u64),
    ) -> Clip {
        let tech = Arc::new(tech);
        let xs = [0, 2000, 4000];
        let ys = [0, 1200];
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            need: 0,
            along_pitch: 200,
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
            ends: false,
            hops: false,
            ww: super::super::graph::WrongWay::default(),
            extent: 0,
        };
        let nets: Vec<DetailedNet> = specs.iter().map(|s| net(s.net, s.terms.clone())).collect();
        let inp = input(nets);
        let win = RWin {
            lo: (0, 0),
            hi: (1, 0),
            rect: win_rect,
            level: 0,
            colour: 0,
            viols: Vec::new(),
        };
        let size = (2, 1);
        let uses: Vec<LayerUse> = [true, false]
            .iter()
            .map(|&horizontal| LayerUse {
                used: vec![true; if horizontal { size.1 } else { size.0 }],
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
            phase.empty.then_some(&movable[..]),
        );
        let mut search = Search::new(graph.n_nodes as usize, graph.n_states as usize, 2, size, 0);
        let base = graph.marks.clone();
        let mut router = Router {
            kit: &kit,
            input: &inp,
            graph,
            prices: Prices {
                via: 64,
                short,
                fixed: fixed_factor,
                space: 256,
                gap: 256,
                hop: 512,
                min_area: 128,
                outside: 1,
                across: 0,
                access: 0,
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
                lo: (0, 0),
                hi: (1, 0),
                margin: 0,
                empty: phase.empty && empties.get(k).copied().unwrap_or(true),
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
            &options(),
            &win,
            &mut router,
            &mut search,
            &members,
            &live,
            ctx,
            &base,
            &[],
            1,
            true,
            8,
            phase,
            area,
        );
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
        }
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
        };
        (vec![a, b], vec![z])
    }

    /// A technology whose `m1` has a convex corner spacing of 100 and no other rule.
    fn tech_corner() -> Tech {
        let l = |name: &str, kind, direction| Layer {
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
        rules[0].corner_spacing.push(sc_db::library::CornerSpacing {
            corner: sc_db::library::CornerKind::Convex {
                same_mask: false,
                only: None,
                except_eol: None,
            },
            except_same: None,
            rows: vec![sc_db::library::CornerSpacingRow {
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
        };
        let area = rect(0, 0, 4000, 1200);
        let o = options();
        let phase = Phase::clash(&o);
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
        };
        let area = rect(0, 0, 4000, 1200);
        let o = options();
        let phase = Phase {
            empty: false,
            ..Phase::clash(&o)
        };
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
    fn a_patch_goes_past_the_other_shape_on_either_side_and_for_a_shape_of_the_same_net() {
        let tech = tech_corner();
        let xs = [0, 2000];
        let kit = Kit {
            layers: vec![LayerInfo {
                lib: 0,
                horizontal: true,
                width: 100,
                tracks: vec![100],
                need: 0,
                along_pitch: 200,
                wrong_way: false,
            }],
            pairs: Vec::new(),
            xs: &xs,
            ys: &xs,
            pitch: 200,
            tech: &tech,
            ends: false,
            hops: false,
            ww: super::super::graph::WrongWay::default(),
            extent: 0,
        };
        let shape = |net, x0, y0, x1, y1| Shape {
            layer: 0,
            owner: Owner::Net(net),
            rect: rect(x0, y0, x1, y1),
            class: Class::Routed,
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
        let o = options();
        let empty = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
        let c = clip(&specs, &fixed, &empty, area);
        assert_eq!(c.before, 1);
        assert!(!c.out.2, "the clip was refused");
        assert_eq!(c.now, 0, "an empty clip leaves the violation");
        assert!(c.out.0[0].is_some(), "the victim did not move");
        assert!(c.out.0[1].is_some(), "the blocker did not move");
        // One pass: each of the two nets is searched once, and none is tried a second time.
        assert_eq!((c.out.1, c.out.4), (2, 1));
        let among = Phase {
            empty: false,
            ties: false,
            ..Phase::clash(&o)
        };
        let c = clip(&specs, &fixed, &among, area);
        assert!(c.out.2, "the clip among the old metal was kept");
        assert!(c.out.0.iter().all(Option::is_none));
        assert_eq!(c.before, c.now);
    }

    #[test]
    fn a_blocker_with_its_metal_is_routed_when_the_victims_new_route_shorts_it_and_the_clip_ends_clean()
     {
        let (specs, fixed) = boxed();
        let area = rect(0, 0, 4000, 1200);
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
        // Only the victim starts empty; the blocker owns no violation and keeps its metal.
        let c = clip_empty(&specs, &fixed, &phase, area, &[true, false]);
        assert_eq!(c.before, 1);
        assert!(!c.out.2, "the clip was refused");
        assert_eq!(c.now, 0, "the clip ends clean");
        assert!(c.out.0[0].is_some(), "the victim did not move");
        assert!(c.out.0[1].is_some(), "the blocker was not routed");
        // The victim is searched first, its new route shorts the blocker, which is named and
        // searched once; the victim's own count of tries stays one.
        let s = c.out.5;
        assert_eq!(
            (s.empty, s.searched, s.named),
            (1, 2, 1),
            "the blocker is named, not started"
        );
    }

    #[test]
    fn the_owner_of_a_violation_outside_the_plan_that_keeps_its_metal_is_searched() {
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
        });
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
        let area = rect(0, 0, 4000, 1200);
        let c = clip_empty(&specs, &fixed, &phase, area, &[true, false, false]);
        assert_eq!(c.before, 2);
        assert!(c.out.0[2].is_some(), "the owner was never searched");
        assert_eq!(c.now, 0);
    }

    #[test]
    fn a_named_member_whose_search_fails_keeps_its_metal() {
        let (mut specs, fixed) = boxed();
        specs[1].blind = true;
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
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
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
        let c = clip_empty(&specs, &fixed, &phase, area, &[true, false, false]);
        assert_eq!(c.now, 0);
        assert!(c.out.0[0].is_some() && c.out.0[1].is_some());
        assert!(c.out.0[2].is_none(), "the far net kept its metal");
        assert_eq!(c.after[2], (specs[2].wires.clone(), specs[2].vias.clone()));
        let s = c.out.5;
        assert_eq!((s.empty, s.searched, s.named), (1, 2, 1), "{s:?}");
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
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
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
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
        let wall = rect(1950, 300, 2050, 900);
        for owner in [Owner::Blockage(0), Owner::Net(99)] {
            let (specs, mut fixed) = boxed();
            fixed[0].owner = owner;
            fixed[0].rect = wall;
            let c = clip_priced(&specs, &fixed, &phase, &[true, false], (256, 10));
            assert_eq!(c.now, 0, "{owner:?}");
            assert!(!meets(&c, 0, wall), "the victim crossed {owner:?}");
        }
    }

    #[test]
    fn a_net_that_is_no_member_blocks_every_net_and_a_member_does_not() {
        use super::super::graph::{FIXED, HELD, MANY};
        let tech = Arc::new(tech());
        let xs = [0, 2000, 4000];
        let ys = [0, 1200];
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            need: 0,
            along_pitch: 200,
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
            ends: false,
            hops: false,
            ww: super::super::graph::WrongWay::default(),
            extent: 0,
        };
        let on = |net, r| Shape {
            layer: 0,
            owner: Owner::Net(net),
            rect: r,
            class: Class::Routed,
        };
        let shapes = vec![
            on(1, rect(300, 500, 700, 600)),
            on(2, rect(2300, 500, 2700, 600)),
        ];
        let marks_of = |shapes: Vec<Shape>, movable: Option<&[u32]>| {
            let (e, _) = Engine::build(Arc::clone(&tech), shapes, Scope::All).unwrap();
            let uses: Vec<LayerUse> = [true, false]
                .iter()
                .map(|&h| LayerUse {
                    used: vec![true; if h { 1 } else { 2 }],
                    forced: Vec::new(),
                    coords: Vec::new(),
                })
                .collect();
            let mut g = WindowGraph::build(&kit, rect(0, 0, 4000, 1200), (0, 0), (2, 1), &uses);
            mark_engine(&mut g, &kit, &e, rect(0, 0, 4000, 1200), movable);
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
        // A blockage is no net: it is FIXED whether or not a movable list is given.
        let block = Shape {
            layer: 0,
            owner: Owner::Blockage(0),
            rect: rect(3300, 500, 3700, 600),
            class: Class::Fixed,
        };
        let mut with = shapes.clone();
        with.push(block);
        for movable in [None, Some(&[1u32][..])] {
            let m = marks_of(with.clone(), movable);
            assert!(m.contains(&FIXED), "{movable:?}");
            assert!(!m.contains(&MANY), "{movable:?}");
        }
        // A blockage on the metal of a net: the site is FIXED, not that net and not MANY.
        let over = vec![
            on(1, rect(300, 500, 700, 600)),
            Shape {
                layer: 0,
                owner: Owner::Blockage(0),
                rect: rect(300, 500, 700, 600),
                class: Class::Fixed,
            },
        ];
        for movable in [None, Some(&[1u32][..])] {
            let m = marks_of(over.clone(), movable);
            assert!(m.contains(&FIXED), "{movable:?}");
            assert!(!m.contains(&1) && !m.contains(&MANY), "{movable:?}");
        }
    }

    #[test]
    fn the_clip_starts_empty_with_the_owners_and_the_nets_within_two_widths_on_the_marker_layer() {
        let tech = Arc::new(tech());
        let xs = [0, 2000, 4000];
        let ys = [0, 1200];
        let layer = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: (0..100).map(|k| 100 + 200 * k).collect(),
            need: 0,
            along_pitch: 200,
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
            ends: false,
            hops: false,
            ww: super::super::graph::WrongWay::default(),
            extent: 0,
        };
        let on = |layer, net, r| Shape {
            layer,
            owner: Owner::Net(net),
            rect: r,
            class: Class::Routed,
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
        ];
        let (e, _) = Engine::build(Arc::clone(&tech), shapes, Scope::Routed).unwrap();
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
            level: 0,
            colour: 0,
            viols: vec![0],
        };
        let index_of = |id: u32| Some(id);
        let got = ripped_of(&kit, &e, &w, &viols, &index_of, Rip::All);
        assert_eq!(
            got,
            [
                (1, true, true),
                (2, true, true),
                (3, false, true),
                (4, false, false),
                (5, false, false)
            ]
        );
        // The search rips the owners only.
        let got = ripped_of(&kit, &e, &w, &viols, &index_of, Rip::Owners);
        assert_eq!(got, [(1, true, false), (2, true, false)]);
        // A marker on the cut layer belongs to the metals above and below it: the metal above
        // starts empty too.
        let cut: Vec<Violation> = viols.iter().map(|v| Violation { layer: 1, ..*v }).collect();
        let got = ripped_of(&kit, &e, &w, &cut, &index_of, Rip::All);
        assert_eq!(
            got,
            [
                (1, true, true),
                (2, true, true),
                (3, false, true),
                (4, false, false),
                (5, false, true)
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
        }
    }

    #[test]
    fn a_failed_search_in_an_empty_clip_puts_the_old_metal_back_and_the_others_still_count() {
        // `X` cannot be routed again (no node at its first pin): its old metal must be in the
        // clip again for the best state to count, and `Y` clears its short on its own.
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
            },
            Shape {
                layer: 0,
                owner: Owner::Blockage(1),
                rect: rect(1900, 1000, 2100, 1200),
                class: Class::Fixed,
            },
        ];
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
        let c = clip(&[x, y], &fixed, &phase, rect(0, 0, 4000, 1200));
        assert_eq!((c.before, c.now), (2, 1));
        assert!(!c.out.2, "the clip was refused");
        assert!(c.out.0[0].is_none(), "the net that failed has new metal");
        assert!(c.out.0[1].is_some(), "the other net did not move");
        assert_eq!(c.after[0].0, vec![h(0, 500, 3500, 500)]);
    }

    #[test]
    fn a_clip_whose_best_state_equals_its_start_is_kept_with_ties_and_refused_without() {
        // The victim cannot be cleared: every route meets the wall, the best state is the start.
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let o = options();
        let area = rect(0, 0, 4000, 1200);
        let strict = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
        let ties = Phase {
            ties: true,
            ..Phase::clash(&o)
        };
        let c = clip(&[a], &[wall(1900, 2100)], &strict, area);
        assert_eq!((c.before, c.now), (1, 1));
        assert!(
            c.out.2 && c.out.0[0].is_none(),
            "a clip as good as its start was kept"
        );
        let a = Spec {
            net: 1,
            terms: vec![t(500, 500, 0), t(3500, 500, 0)],
            wires: vec![h(0, 500, 3500, 500)],
            vias: Vec::new(),
            blind: false,
        };
        let c = clip(&[a], &[wall(1900, 2100)], &ties, area);
        assert_eq!((c.before, c.now), (1, 1));
        assert!(
            !c.out.2 && c.out.0[0].is_some(),
            "a clip as good as its start was refused"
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
        };
        let wire = |x0: i32| Shape {
            layer: 0,
            owner: Owner::Net(7),
            rect: rect(x0, 450, 3000, 550),
            class: Class::Routed,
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
        // The same world with the failing net last: the state is complete only when its old metal
        // is back, and then it is a candidate for the best.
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
            },
            Shape {
                layer: 0,
                owner: Owner::Blockage(1),
                rect: rect(1900, 1000, 2100, 1200),
                class: Class::Fixed,
            },
        ];
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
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
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
        let c = clip(&[y, x], &[], &phase, rect(0, 0, 4000, 1200));
        assert!(c.before > 0);
        assert_eq!(c.now, 0, "the net was not queued again");
        assert!(c.out.0[0].is_some() && c.out.0[1].is_none());
    }

    #[test]
    fn a_violation_left_of_the_clip_is_the_clips_when_it_counts_over_its_area() {
        // A stub of the net reaches left over the clip's edge and shorts a fixed shape there: the
        // short starts left of the clip. Counted over the grown area the clip clears it; counted
        // over the clip alone there is nothing to do.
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
        };
        let o = options();
        let phase = Phase {
            ties: false,
            ..Phase::clash(&o)
        };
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
        let c = clip_in(&[a], &[z], &phase, win, win, &[], (1024, 1));
        assert_eq!(c.out.1, 0, "a clip with no violation of its own searched");
    }
}
