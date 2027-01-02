//! Detailed routing: the repair of the reference router, whose row 0 makes the first routes.
//!
//! The method is the sparse grid graph and the minimum-area-captured search of Dr. CU (G. Chen,
//! C.-W. Pui, H. Li, E. F. Y. Young, IEEE TCAD 2020, doi 10.1109/TCAD.2019.2927542), run in clips
//! of the design with colours as in `TritonRoute` (A. B. Kahng, L. Wang, B. Xu, IEEE TCAD 2021,
//! doi 10.1109/TCAD.2020.3003234).
//!
//! - `prep`: the guide of each net and the reach of a clip edge.
//! - `initdr`: the members of the clips of row 0 and the plan of each net in a clip.
//! - `graph`: the graph of one clip and its conflict marks.
//! - `window`: the search of one clip.
//! - `via_only`: what is kept off the pins that are reached by a via inside them only.
//! - `repair`, `strategy`, `flows`: the rows of the table, the clips of a row and their order.
//! - `saved`: the state between rows as a file.
//!
//! **Parallel.** Per net the guide; per clip the routing, in a dependency order by colour; per net
//! the connectivity check. The result does not depend on the thread count: every unit reads the
//! input and the results of the clips of lower colours, and the outputs land in slots by index.
//! Peak memory beyond the input is the guides, the routed metal, the shape store (32 bytes a
//! shape and its bins, no polygon geometry), and threads times the largest clip graph and local
//! engine.

#![allow(
    clippy::items_after_statements,
    clippy::cast_possible_truncation,
    reason = "net, window and crossing counts below 2^31 of a pass"
)]

pub mod counters;
pub mod eco;
pub(crate) mod flows;
pub(crate) mod graph;
pub mod held;
pub(crate) mod incr;
pub(crate) mod initdr;
pub(crate) mod loops;
pub(crate) mod pins;
pub(crate) mod prep;
pub mod repair;
pub mod saved;
pub mod stall;
pub mod strategy;
pub(crate) mod via_only;
pub(crate) mod window;

use crate::rows::RowUnits;
use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_core::dsu::Dsu;
use craft_core::geom::{Point, Rect};
use craft_kernel::Job;
use sc_drc::Tech;
use sc_drc::rules::Side;
use sc_drc::{Owner, Store};

use self::graph::{Kit, LayerInfo, PairVia};
use self::prep::NetGuide;
use crate::access::{AccessVia, Phased};
use crate::codes::{NO_LAYER_VIA, NOT_ALTERNATING, WRONG_WAY_RULES};

/// A wire of a guide: layer, row or column, first and last `GCell` along it.
pub type GWire = (u8, u16, u16, u16);
/// A via of a guide: lower layer, column, row.
pub type GGuideVia = (u8, u16, u16);

/// A routing layer of the range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailedLayer {
    /// The library index.
    pub lib: u16,
    /// True for horizontal wires.
    pub horizontal: bool,
    /// The wire width.
    pub width: i32,
    /// The tracks across the wires, ascending, no repeats.
    pub tracks: Vec<i32>,
}

/// Where a net ends at a pin: a chosen access point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terminal {
    /// The point.
    pub at: Point,
    /// The layer of the range where the search ends: the top of the access via, or the layer of
    /// a pin inside the range.
    pub layer: u8,
    /// The via from the pin, an index into the vias of the input; `None` on the pin metal.
    pub via: Option<u32>,
}

/// The class of a net for the counters of the repair: the repair routes every class alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct NetClass {
    /// A net of a clock tree.
    pub clock: bool,
    /// A net with a non-default routing rule.
    pub ndr: bool,
}

/// A net to route.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DetailedNet {
    /// The owner of its shapes: the net row.
    pub id: u32,
    /// Its pins, each at its preferred access point. A pin with no access is not here.
    pub terminals: Vec<Terminal>,
    /// The other access points of each pin, parallel to `terminals`, best first; the route may
    /// end a pin at any of them (`DetailedOptions::access_points`). Empty, or shorter than
    /// `terminals`, for pins with one point.
    pub alts: Vec<Vec<Terminal>>,
    /// The metal of its pins on the routing layers (the index of the layer, the placed shape):
    /// cell pins, macro pins and I/O pins. It counts in the polygon of the net for the minimum
    /// area, so a via on a pin that holds the area gets no patch.
    pub pin_metal: Vec<(u8, Rect)>,
    /// The wires of its guide.
    pub wires: Vec<GWire>,
    /// The vias of its guide.
    pub vias: Vec<GGuideVia>,
    /// Its class; it only sorts the counters of the repair and changes no route.
    pub class: NetClass,
    /// Its pins with `VIAINPINONLY` on the layers of the range: no planar connection to them.
    pub via_only: Vec<ViaOnlyPin>,
}

/// One pin (port) with `VIAINPINONLY` with shapes on a layer of the range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViaOnlyPin {
    /// The index of the layer in the range.
    pub layer: u8,
    /// All placed shapes of the pin, by library layer: a cut of a via is inside the pin by
    /// those below or above it.
    pub shapes: Vec<(u16, Rect)>,
    /// The pads on the layer of the vias of the access points of the pin. Planar metal of the
    /// net that touched one would join the pin through it.
    pub pads: Vec<Rect>,
}

/// The input of a pass.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DetailedInput {
    /// The `GCell` boundaries along x, ascending: one more than the columns.
    pub xs: Vec<i32>,
    /// The `GCell` boundaries along y.
    pub ys: Vec<i32>,
    /// The routing layers, lowest first.
    pub layers: Vec<DetailedLayer>,
    /// The layers below the range that access vias leave from (direction and tracks), for the
    /// points off their tracks. A via whose bottom layer is in no list has no such price.
    pub pin_layers: Vec<DetailedLayer>,
    /// The vias a route may use.
    pub vias: Vec<AccessVia>,
    /// The nets, ascending by `id`.
    pub nets: Vec<DetailedNet>,
    /// The metal the repair keeps (see [`held`]); empty for a route from nothing.
    pub held: held::Held,
    /// The masks of the wires and via pads, on the layers that have them.
    pub masks: crate::masks::WireMasks,
}

impl DetailedInput {
    /// The index of the net with `id` in `nets`, which ascend by id (`route.detailed` and
    /// `route.eco` build them in net row order), found by a search.
    #[must_use]
    pub fn net_index(&self, id: u32) -> Option<usize> {
        self.nets.binary_search_by_key(&id, |n| n.id).ok()
    }
}

/// The knobs of a pass; see `RouteDetailedKnobs`.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per knob of the pass"
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetailedOptions {
    /// The extra length factor of wire outside the guide.
    pub outside_guide: u32,
    /// The length factor of wrong-way wire on one-direction layers (steps against the direction
    /// and stubs from off-track points); 0 switches wrong-way wiring off.
    pub wrong_way_factor: u32,
    /// Let the route end a pin at any of its access points (`DetailedNet::alts`).
    pub access_points: bool,
    /// The price of ending a pin at a point other than the preferred one, in pitches.
    pub access_cost: u32,
    /// Let the repair choose the point of a pin again when it rips a net in a window (needs
    /// `access_points`).
    pub repair_access: bool,
    /// The last row of the table of the repair that runs (`strategy::TABLE`); 0 runs row 0
    /// only.
    pub iterations: u32,
    /// The stall rule (`stall::StallRule`); `StallRule::OFF` runs the whole table.
    pub stall: stall::StallRule,
}

/// How much the repair spends before it stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    /// Ends the repair after the first block of rows that rip the nets with a violation.
    Low,
    /// The whole table. The default.
    Normal,
    /// The whole table.
    High,
}

impl Effort {
    /// The name of the level, as the parameter spells it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }

    /// The last row of the table of the repair that the level runs: the end of the first block
    /// of rows that rip the nets with a violation for `Low`, the last row for the others.
    #[must_use]
    pub fn last_row(self) -> u32 {
        match self {
            Self::Low => 16,
            Self::Normal | Self::High => 64,
        }
    }
}

/// A routed wire, centre line, from `a` to `b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RoutedWire {
    /// The layer of the range.
    pub layer: u8,
    /// One end.
    pub a: Point,
    /// The other end.
    pub b: Point,
}

/// A routed via.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RoutedVia {
    /// The via, an index into the vias of the input.
    pub via: u32,
    /// The origin.
    pub at: Point,
}

/// The route of one net.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoutedNet {
    /// The wires, sorted.
    pub wires: Vec<RoutedWire>,
    /// The vias, the access vias included, sorted.
    pub vias: Vec<RoutedVia>,
}

/// What a pass gives.
#[derive(Clone, Debug, Default)]
pub struct DetailedResult {
    /// The routes, by the order of the input's nets.
    pub routes: Vec<RoutedNet>,
    /// The nets whose terminals the routes leave apart, by index into the input, ascending.
    pub opens: Vec<u32>,
    /// The repair, per iteration.
    pub repair: repair::RepairReport,
    /// The notes of the pass, in layer order.
    pub notes: Vec<Diagnostic>,
    /// The track assignment that ran before the repair: the wires row 0 starts from and the
    /// counts.
    pub ta: crate::ta::TaResult,
    /// The nets whose routes hold a loop (more than one way between two points), by index into
    /// the input, ascending. The check of the repair leaves a loop it cannot judge, and the
    /// last iteration takes back a removal that would make it worse.
    pub loops_left: Vec<u32>,
}

fn bbox(pieces: impl Iterator<Item = Rect>) -> Option<Rect> {
    let mut out: Option<Rect> = None;
    for r in pieces {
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

/// What [`choose_vias`] orders by: not legal, breaks an adjacent cut rule, not a `DEFAULT`
/// via, the width of the pads across the wires, the place in the list.
type Score = (bool, bool, bool, i64, usize);

/// The via of each pair of neighbouring layers: legal enclosure first, then a via that breaks no
/// `ADJACENTCUTS` rule by itself, then a `DEFAULT` via,
/// then the pad nearest the wire on both layers, then the order of the list. The pad runs along
/// each layer, so that a via on two neighbouring tracks stays clear of the next one.
///
/// # Errors
/// `RTE0020` for a pair with no via at all.
#[allow(clippy::cast_possible_truncation, reason = "few vias")]
pub(crate) fn choose_vias(input: &DetailedInput, tech: &Tech) -> Result<Vec<PairVia>, Diagnostic> {
    let mut out = Vec::new();
    for pair in input.layers.windows(2) {
        let (lo, hi) = (&pair[0], &pair[1]);
        let mut best: Option<(Score, PairVia)> = None;
        for (k, v) in input.vias.iter().enumerate() {
            if v.bottom != lo.lib || v.top != hi.lib {
                continue;
            }
            let on = |lib: u16| bbox(v.pieces.iter().filter(|p| p.layer == lib).map(|p| p.rect));
            let (Some(b), Some(c), Some(t)) = (on(v.bottom), on(v.cut), on(v.top)) else {
                continue;
            };
            let cut_lib = usize::from(v.cut);
            let legal = tech.enclosed(cut_lib, Side::Below, c, b)
                && tech.enclosed(cut_lib, Side::Above, c, t);
            // The width across the wires on both layers.
            let across = |r: Rect, h: bool| if h { r.height() } else { r.width() };
            let broken = !tech.adjacent_rules(cut_lib).is_empty() && {
                let cuts: Vec<Rect> = v
                    .pieces
                    .iter()
                    .filter(|p| p.layer == v.cut)
                    .map(|p| p.rect)
                    .collect();
                tech.via_breaks_adjacent(cut_lib, &cuts, b, t)
            };
            let score = (
                !legal,
                broken,
                !v.default,
                across(b, lo.horizontal) + across(t, hi.horizontal),
                k,
            );
            if best.as_ref().is_none_or(|x| score < x.0) {
                best = Some((
                    score,
                    PairVia {
                        via: k as u32,
                        cut_lib: v.cut,
                        bottom: b,
                        cut: c,
                        top: t,
                    },
                ));
            }
        }
        let Some((_, p)) = best else {
            return Err(Diagnostic::new(
                NO_LAYER_VIA,
                format!(
                    "no via connects library layers {} and {}; the technology LEF must list one or a generate rule",
                    lo.lib, hi.lib
                ),
            ));
        };
        out.push(p);
    }
    Ok(out)
}

/// How far a via of the input reaches from its origin.
fn via_extent(input: &DetailedInput) -> i32 {
    input
        .vias
        .iter()
        .flat_map(|v| v.pieces.iter())
        .map(|p| {
            p.rect
                .lo
                .x
                .abs()
                .max(p.rect.hi.x.abs())
                .max(p.rect.lo.y.abs())
                .max(p.rect.hi.y.abs())
        })
        .max()
        .unwrap_or(0)
}

/// The tables of a pass.
#[allow(clippy::cast_possible_truncation, reason = "lengths inside the die")]
pub(crate) fn kit_of<'a>(
    input: &'a DetailedInput,
    pairs: Vec<PairVia>,
    tech: &'a Tech,
    options: &DetailedOptions,
    notes: &mut Vec<Diagnostic>,
) -> Result<Kit<'a>, Diagnostic> {
    let mut layers = Vec::with_capacity(input.layers.len());
    let n = input.layers.len();
    for w in input.layers.windows(2) {
        if w[0].horizontal == w[1].horizontal {
            return Err(Diagnostic::new(
                NOT_ALTERNATING,
                format!(
                    "library layers {} and {} run in one direction; a pass needs alternating layers",
                    w[0].lib, w[1].lib
                ),
            ));
        }
    }
    let pitch = |t: &[i32]| t.windows(2).map(|w| w[1] - w[0]).min().unwrap_or(0);
    let mut smallest = i64::MAX;
    for x in &input.layers {
        let p = i64::from(pitch(&x.tracks));
        if p > 0 {
            smallest = smallest.min(p);
        }
        // Wrong-way steps: a layer whose polygons must be rectangles (`LEF58_RECTONLY`) has none.
        // A layer with width or spacing rules for wires against its direction has none (neither
        // the checker nor the marks check them); it is a note.
        let lib = usize::from(x.lib);
        let rect_only = tech.layers.get(lib).is_some_and(|t| t.rect_only);
        let wrong_rules = tech
            .layers
            .get(lib)
            .is_some_and(|t| t.wrong_direction_rules);
        let wanted = options.wrong_way_factor > 0 && n > 1 && !rect_only;
        let name = tech.layers.get(lib).map_or("?", |t| t.name.as_str());
        if wanted && wrong_rules {
            notes.push(Diagnostic::new(
                WRONG_WAY_RULES,
                format!(
                    "wrong-way wiring is off on layer {name}: the layer has rules for wires against its direction"
                ),
            ));
        }
        layers.push(LayerInfo {
            lib: x.lib,
            horizontal: x.horizontal,
            width: x.width,
            tracks: x.tracks.clone(),
            layer_pitch: pitch(&x.tracks),
            wrong_way: wanted && !wrong_rules,
        });
    }
    Ok(Kit {
        layers,
        pairs,
        xs: &input.xs,
        ys: &input.ys,
        pitch: if smallest == i64::MAX { 1 } else { smallest },
        tech,
        extent: via_extent(input),
        masks: &input.masks,
    })
}

/// Routes `input` around the shapes of `store` (fixed shapes and the access vias), then repairs
/// the violations for at most `options.iterations` iterations. Each window reads a local engine
/// of the polygons around it, built in its task from the shape store; no engine of every shape is
/// built, the repair edits the store.
///
/// A cancel of `job` after the first iteration of the repair ended returns the best state of the
/// iterations that ended, with the stop [`repair::RepairStop::Cancelled`]; what follows the
/// repair here checks no job.
///
/// # Errors
/// `KRN0003` when `job` is cancelled before the first iteration of the repair ended, `RTE0020` or
/// `RTE0021` for a library without what the search needs.
pub fn route(
    input: &DetailedInput,
    store: Store,
    options: &DetailedOptions,
    job: &Job,
    live: &Live,
    rows: &RowUnits,
) -> Result<DetailedResult, Diagnostic> {
    route_with(input, store, options, job, live, rows, &mut |_| {})
}

/// [`route`] with `on_iter`, called from the serial part of the repair when each iteration ends
/// (row 0 is iteration 0): one call per iteration, in order, at any thread count.
///
/// # Errors
/// As [`route`].
pub fn route_with(
    input: &DetailedInput,
    store: Store,
    options: &DetailedOptions,
    job: &Job,
    live: &Live,
    rows: &RowUnits,
    on_iter: &mut dyn FnMut(&repair::IterDone<'_>),
) -> Result<DetailedResult, Diagnostic> {
    route_rows(
        input,
        store,
        options,
        job,
        live,
        rows,
        on_iter,
        &mut saved::RowIo::default(),
    )
}

/// [`route_with`] with saved rows: `io.save` is called with the file of the state after each
/// finished row of the repair, and with `io.resume` the pass does not run the windows but loads
/// the picks and the state of the row before `io.start_row` and goes on at that row. The result
/// equals that of the run that saved the file, at any thread count, when the input, the store and
/// the options are those of that run.
///
/// # Errors
/// As [`route`]; `RTE0043` when the file cannot be used or holds another row than the one before
/// `io.start_row`.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs and the two callbacks"
)]
pub fn route_rows(
    input: &DetailedInput,
    store: Store,
    options: &DetailedOptions,
    job: &Job,
    live: &Live,
    rows: &RowUnits,
    on_iter: &mut dyn FnMut(&repair::IterDone<'_>),
    io: &mut saved::RowIo<'_>,
) -> Result<DetailedResult, Diagnostic> {
    let env = RunEnv {
        options,
        job,
        live,
        rows,
    };
    route_inner(input, store, &env, on_iter, io, None).map(|r| r.0)
}

/// What a run of the repair reads besides its input and its store: the options, the job, the
/// live reporter and the row units.
pub struct RunEnv<'a> {
    pub options: &'a DetailedOptions,
    pub job: &'a Job,
    pub live: &'a Live,
    pub rows: &'a RowUnits,
}

/// The state of the saved rows that a resumed run starts from, or `None` for a run from the
/// start.
///
/// # Errors
/// `RTE0043` when the file cannot be used, holds another row than the one before
/// `io.start_row`, or the repair is off.
fn resumed_rows(
    io: &saved::RowIo<'_>,
    input: &DetailedInput,
    options: &DetailedOptions,
) -> Result<Option<saved::Carried>, Diagnostic> {
    let Some(bytes) = io.resume else {
        return Ok(None);
    };
    let carried = saved::decode(bytes, input)?;
    if io.start_row == 0 || carried.row + 1 != io.start_row {
        return Err(Diagnostic::new(
            crate::codes::SAVED_ROWS,
            format!(
                "the saved rows cannot be used: the file holds row {} and the repair was asked to start at row {}",
                carried.row, io.start_row
            ),
        ));
    }
    if options.iterations == 0 {
        return Err(Diagnostic::new(
            crate::codes::SAVED_ROWS,
            "the saved rows cannot be used: the repair is off",
        ));
    }
    Ok(Some(carried))
}

/// The guide of every net of `input`, in net order.
fn net_guides(
    kit: &Kit<'_>,
    input: &DetailedInput,
    phases: &Phased<'_>,
) -> Result<Vec<NetGuide>, Diagnostic> {
    let ids: Vec<(usize, usize)> = (0..input.nets.len())
        .step_by(1 << 10)
        .map(|s| (s, (s + (1 << 10)).min(input.nets.len())))
        .collect();
    let guides: Vec<Vec<NetGuide>> = phases.map("guides", &ids, |_, &(s, e)| {
        Ok(input.nets[s..e]
            .iter()
            .map(|n| prep::guide_of(kit, n))
            .collect())
    })?;
    Ok(guides.into_iter().flatten().collect())
}

/// The guides track assignment reads in an ECO: the changed nets and the nets that join an open
/// pin to their metal keep their guide, the others get none and keep their metal. A net that
/// keeps its metal also gets its wires: they route it if its window fails.
fn eco_guides(plan: &eco::Plan, guides: &[NetGuide]) -> Vec<NetGuide> {
    guides
        .iter()
        .enumerate()
        .map(|(k, g)| {
            if plan.changed[k] || plan.local[k] {
                g.clone()
            } else {
                NetGuide::default()
            }
        })
        .collect()
}

/// The access vias of the pins, as metal of the nets, in the store of fixed shapes: a resumed run
/// and an ECO hold them in the metal already and drop the preferred ones from the shapes, else
/// the routes take them.
fn swap_access_vias(
    fixed: &mut Vec<sc_drc::shape::Shape>,
    input: &DetailedInput,
    routes: &mut [RoutedNet],
    phases: &Phased<'_>,
    metal_holds_them: bool,
) {
    if metal_holds_them {
        phases.serial("swap_access", || drop_preferred_vias(fixed, input));
    } else {
        access_into_routes(fixed, input, routes, phases);
    }
}

/// A route with the access vias of its terminals, in canonical order, split at its junctions,
/// and whether its terminals are still open.
fn tidy_net(
    kit: &Kit<'_>,
    input: &DetailedInput,
    r: &RoutedNet,
    k: usize,
    terms: &[Vec<Terminal>],
) -> (RoutedNet, bool) {
    let mut r = r.clone();
    let terminals = repair::terminals_now(terms, input, k);
    for t in terminals {
        if let Some(v) = t.via {
            r.vias.push(RoutedVia { via: v, at: t.at });
        }
    }
    r.vias.sort_unstable();
    r.vias.dedup();
    split_at_junctions(kit, input, &mut r, &[]);
    let open = !connected(kit, input, terminals, &r);
    (r, open)
}

/// [`tidy_net`] of every net of `metal`, in chunks of `chunks` in net order.
fn tidy_all(
    kit: &Kit<'_>,
    input: &DetailedInput,
    phases: &Phased<'_>,
    chunks: &[&[u32]],
    metal: &[RoutedNet],
    terms: &[Vec<Terminal>],
) -> Result<Vec<Vec<(RoutedNet, bool)>>, Diagnostic> {
    phases.map("tidy", chunks, |_, c| {
        Ok(c.iter()
            .map(|&k| tidy_net(kit, input, &metal[k as usize], k as usize, terms))
            .collect::<Vec<_>>())
    })
}

/// The nets of an ECO whose metal differs from what it started with (`start`), against the
/// result (`after`) in the same form.
fn eco_rerouted(
    kit: &Kit<'_>,
    input: &DetailedInput,
    phases: &Phased<'_>,
    chunks: &[&[u32]],
    (plan, start): (&eco::Plan, &eco::Start<'_>),
    after: &[Vec<(RoutedNet, bool)>],
) -> Result<Vec<u32>, Diagnostic> {
    let before: Vec<RoutedNet> = tidy_all(kit, input, phases, chunks, start.metal, &plan.terms)?
        .into_iter()
        .flatten()
        .map(|x| x.0)
        .collect();
    let after: Vec<RoutedNet> = after.iter().flatten().map(|x| x.0.clone()).collect();
    Ok(eco::differing(&before, &after))
}

/// The result of a run from the tidied routes, in net order, the report of the repair and the
/// notes so far.
fn result_of(
    tidy: Vec<Vec<(RoutedNet, bool)>>,
    report: repair::RepairReport,
    mut notes: Vec<Diagnostic>,
    (ta, loops_left): (crate::ta::TaResult, Vec<u32>),
) -> DetailedResult {
    let mut routes = Vec::with_capacity(tidy.iter().map(Vec::len).sum());
    let mut opens = Vec::new();
    for (k, (r, open)) in tidy.into_iter().flatten().enumerate() {
        routes.push(r);
        if open {
            opens.push(k as u32);
        }
    }
    if report.search.too_large > 0 {
        notes.push(Diagnostic::new(
            crate::codes::CLIP_TOO_LARGE,
            format!(
                "{} clips of the repair need more nodes than a clip may hold; their nets keep their metal",
                report.search.too_large
            ),
        ));
    }
    DetailedResult {
        routes,
        opens,
        repair: report,
        notes,
        ta,
        loops_left,
    }
}

/// The nets of the routes kept that still hold a loop, in net order.
fn nets_with_loops(
    kit: &Kit<'_>,
    input: &DetailedInput,
    phases: &Phased<'_>,
    chunks: &[&[u32]],
    tidy: &[Vec<(RoutedNet, bool)>],
    terms: &[Vec<Terminal>],
) -> Result<Vec<u32>, Diagnostic> {
    let nets = phases.map("loops", chunks, |i, c| {
        // No cancel check: a cancelled run still reports the state it keeps, as `tidy_all`.
        Ok(c.iter()
            .enumerate()
            .filter(|&(k, &n)| {
                let t = repair::terminals_now(terms, input, n as usize);
                loops::cycles(kit, input, t, &tidy[i][k].0) > 0
            })
            .map(|(_, &n)| n)
            .collect::<Vec<u32>>())
    })?;
    Ok(nets.into_iter().flatten().collect())
}

/// [`route_rows`], or with `eco` the ECO of [`eco::route_eco`].
pub(crate) fn route_inner(
    input: &DetailedInput,
    store: Store,
    env: &RunEnv<'_>,
    on_iter: &mut dyn FnMut(&repair::IterDone<'_>),
    io: &mut saved::RowIo<'_>,
    eco: Option<&eco::Start<'_>>,
) -> Result<(DetailedResult, Option<eco::EcoReport>), Diagnostic> {
    let RunEnv {
        options,
        job,
        live,
        rows,
    } = *env;
    // The search memories of the windows are freed when the step ends, however it ends.
    let _release = window::release_at_end();
    let tech_arc = store.tech().clone();
    let tech: &Tech = &tech_arc;
    let phases = Phased(live);
    let resumed = resumed_rows(io, input, options)?;
    let pairs = choose_vias(input, tech)?;
    let mut notes = Vec::new();
    let kit = kit_of(input, pairs, tech, options, &mut notes)?;
    // An ECO plans first: the changed nets, the guides from the metal, the start routes.
    let plan = match eco {
        Some(e) => Some(eco::plan(&kit, input, e.metal, &phases)?),
        None => None,
    };
    let input: &DetailedInput = plan.as_ref().map_or(input, |p| &p.input);
    let guides = net_guides(&kit, input, &phases)?;
    // Track assignment reads the guides and the fixed shapes; row 0 of the repair starts from its
    // wires. An ECO routes the changed nets from track assignment; the others keep their metal.
    let ta_guides: Option<Vec<NetGuide>> = plan.as_ref().map(|p| eco_guides(p, &guides));
    let ta = crate::ta::run(
        &kit,
        input,
        ta_guides.as_deref().unwrap_or(&guides),
        &store,
        &[],
        job,
        live,
    )?;
    notes.extend(ta.report.notes.iter().cloned());
    // Row 0 of the repair makes the first routes: the store holds the access vias only.
    let mut routes: Vec<RoutedNet> = match &plan {
        Some(p) => p.routes.clone(),
        None => vec![RoutedNet::default(); input.nets.len()],
    };
    let sets = options.access_points && options.repair_access;
    let r = repair::Repair {
        live,
        rows,
        kit: &kit,
        input,
        sets: input,
        guides: &guides,
        ta: &ta.wires,
        options,
    };
    // The repair checks on one store of the fixed shapes and the routes.
    let carry_resumes = resumed.is_some();
    let mut fixed = store.into_shapes();
    if sets {
        // A resumed run holds the access vias in the saved metal.
        swap_access_vias(
            &mut fixed,
            input,
            &mut routes,
            &phases,
            carry_resumes || plan.is_some(),
        );
    }
    let mut carry = repair::Carry {
        resume: resumed,
        eco: plan.as_ref().map(|p| repair::EcoCarry {
            changed: p.changed.clone(),
            allowed: eco.map_or(0, |e| e.allowed),
            local: p.local.clone(),
            open: p.open.clone(),
            terms: p.terms.clone(),
        }),
        ..repair::Carry::default()
    };
    let has_save = io.save.is_some();
    let mut write = |c: &saved::Carried| -> Result<(), Diagnostic> {
        match io.save.as_mut() {
            Some(save) => save(c.row, &saved::encode(c)),
            None => Ok(()),
        }
    };
    if has_save {
        carry.save = Some(&mut write);
    }
    let (kept, final_terms, report) =
        r.run(&tech_arc, fixed, routes, job, &phases, on_iter, &mut carry)?;
    let routes = kept;
    drop(guides);
    // Access vias, and the canonical order, per net.
    let net_ids: Vec<u32> = (0..input.nets.len() as u32).collect();
    let chunks: Vec<&[u32]> = net_ids.chunks(1 << 12).collect();
    let mut tidy = tidy_all(&kit, input, &phases, &chunks, &routes, &final_terms)?;
    let (held_open, held_released) = settle_holds(&kit, input, &mut tidy, &final_terms);
    let loops_left = nets_with_loops(&kit, input, &phases, &chunks, &tidy, &final_terms)?;
    let eco_report = match (&plan, eco) {
        (Some(p), Some(e)) => Some(eco::EcoReport {
            changed: p.why.clone(),
            rerouted: eco_rerouted(&kit, input, &phases, &chunks, (p, e), &tidy)?,
            fell_back: report.eco_fell_back.clone(),
            held_open,
            held_released,
        }),
        _ => None,
    };
    drop(routes);
    Ok((result_of(tidy, report, notes, (ta, loops_left)), eco_report))
}

/// Settles the holds of an ECO on the tidied routes and gives the held nets (as
/// `DetailedNet::id`, ascending) whose hold failed, and the nets that released a dead hop with
/// the held metal they keep. A hold fails when the held metal is not whole, has a hop end that
/// is a stub, floats, or is bypassed by metal of the net on the layer below that no cut can
/// take out (`held::HeldNet::state`). A net with a loop or a hold that is not whole is settled
/// in steps: the metal below a bypassed hop is cut between its ends; the loop is cut where it
/// may (`loops::look`); a hop that lies on a loop and that no path between the pins uses is
/// released as a whole with the metal that hung on it alone, and the loops that are left are
/// cut (`loops::release_dead`), the other hops of the net stay held and are judged; a hold that
/// failed gets the plain loop removal, since its caller releases it and the ECO that follows
/// does not look at a net it does not change. Parallel over the held nets (each found by a
/// search on the ascending ids of the input), the answers in net order; the new routes are
/// written back serially, in net order. Memory beyond the routes: the new routes of the nets
/// that have one, until they are written back.
fn settle_holds(
    kit: &Kit<'_>,
    input: &DetailedInput,
    tidy: &mut [Vec<(RoutedNet, bool)>],
    terms: &[Vec<Terminal>],
) -> (Vec<u32>, Vec<(u32, RoutedNet)>) {
    /// What was found for one held net: the new route, whether the hold failed, the held metal
    /// left after a release.
    type Found = (Option<(usize, RoutedNet)>, bool, Option<RoutedNet>);
    let nets = input.held.nets();
    // One task per held net, reading the routes as they are; the answers come back in net order.
    let judged: Vec<Found> = craft_kernel::map_range(nets.len(), |i| {
        let h = &nets[i];
        let Some(k) = input.net_index(h.net) else {
            return (None, true, None);
        };
        let slot = &tidy[k >> 12][k & 0xfff].0;
        let t = repair::terminals_now(terms, input, k);
        let state = h.state(input, kit, t, slot);
        if state == held::Hold::Whole && loops::cycles(kit, input, t, slot) == 0 {
            return (None, false, None);
        }
        if state == held::Hold::Bypassed
            && let Some(cut) = h.cut_between_ends(slot)
            && connected(kit, input, t, &cut)
            && h.state(input, kit, t, &cut) == held::Hold::Whole
        {
            return (Some((k, cut)), false, None);
        }
        if let loops::Look::Cut(cut) = loops::look(kit, input, t, slot, Some(h))
            && h.state(input, kit, t, &cut.route) == held::Hold::Whole
        {
            return (Some((k, cut.route)), false, None);
        }
        if let Some(rel) = loops::release_dead(kit, input, t, slot, h) {
            let failed = rel.held.state(input, kit, t, &rel.route) != held::Hold::Whole;
            return (Some((k, rel.route)), failed, Some(rel.held.route));
        }
        let failed = state != held::Hold::Whole;
        let route = if failed && let loops::Look::Cut(cut) = loops::look(kit, input, t, slot, None)
        {
            Some((k, cut.route))
        } else {
            None
        };
        (route, failed, None)
    });
    // The edit of the routes is serial and as long as the new routes (edit-sized).
    let mut open: Vec<u32> = Vec::new();
    let mut released: Vec<(u32, RoutedNet)> = Vec::new();
    for (h, (route, failed, left)) in nets.iter().zip(judged) {
        if let Some((k, route)) = route {
            tidy[k >> 12][k & 0xfff].0 = route;
        }
        if failed {
            open.push(h.net);
        }
        if let Some(left) = left {
            released.push((h.net, left));
        }
    }
    (open, released)
}

/// The independent cycles of the metal `route` of net `net` of `input`: the wires and vias that
/// join two points are edges, and a cycle is an edge that joins two points that are joined
/// already. Zero for a net without a loop; a pass of `route.detailed` or `route.eco` leaves none.
///
/// # Errors
/// `RTE0020` or `RTE0021` for a library without what the search needs.
pub fn independent_cycles(
    input: &DetailedInput,
    tech: &Tech,
    options: &DetailedOptions,
    net: usize,
    route: &RoutedNet,
) -> Result<u32, Diagnostic> {
    let pairs = choose_vias(input, tech)?;
    let kit = kit_of(input, pairs, tech, options, &mut Vec::new())?;
    Ok(loops::cycles(
        &kit,
        input,
        &input.nets[net].terminals,
        route,
    ))
}

/// `route`, the metal of net `net`, without the wires and vias that only close a loop between
/// its pins (the check of the repair, `loops.rs`); `route` itself when it has no loop or the
/// check cannot judge it.
///
/// # Errors
/// As [`independent_cycles`].
pub fn without_loops(
    input: &DetailedInput,
    tech: &Tech,
    options: &DetailedOptions,
    net: usize,
    route: &RoutedNet,
) -> Result<RoutedNet, Diagnostic> {
    let pairs = choose_vias(input, tech)?;
    let kit = kit_of(input, pairs, tech, options, &mut Vec::new())?;
    let t = &input.nets[net].terminals;
    Ok(
        match loops::look(&kit, input, t, route, input.held.of(input.nets[net].id)) {
            loops::Look::Cut(c) => {
                let mut r = c.route;
                // The access vias are the pins' own.
                r.vias.retain(|v| route.vias.binary_search(v).is_ok());
                r
            }
            _ => route.clone(),
        },
    )
}

/// `route`, the metal of net `net`, without the held hops that no path between its pins uses
/// and that lie on a loop (`loops::release_dead`), and without the loops that are left; `None`
/// when no hop is released. The hops that stay are the held metal of `input` that `route`
/// still holds.
///
/// # Errors
/// As [`independent_cycles`].
pub fn without_dead_hops(
    input: &DetailedInput,
    tech: &Tech,
    options: &DetailedOptions,
    net: usize,
    route: &RoutedNet,
) -> Result<Option<RoutedNet>, Diagnostic> {
    let pairs = choose_vias(input, tech)?;
    let kit = kit_of(input, pairs, tech, options, &mut Vec::new())?;
    let t = &input.nets[net].terminals;
    Ok(input
        .held
        .of(input.nets[net].id)
        .and_then(|h| loops::release_dead(&kit, input, t, route, h))
        .map(|r| {
            let mut r = r.route;
            // The access vias are the pins' own.
            r.vias.retain(|v| route.vias.binary_search(v).is_ok());
            r
        }))
}

/// A shape of a via as the store holds it: layer, owner, rectangle.
type Key = (u16, Owner, Rect);

/// The shapes of the via of terminal `t` of net `net`, with their owner, as the store holds them.
fn access_keys(input: &DetailedInput, net: u32, t: &Terminal) -> impl Iterator<Item = Key> {
    let id = input.nets[net as usize].id;
    t.via
        .and_then(|v| input.vias.get(v as usize))
        .into_iter()
        .flat_map(|v| v.pieces.iter())
        .map(move |p| (p.layer, Owner::Net(id), window::moved(p.rect, t.at)))
}

/// True when pin `pin` of net `net` has other points (`DetailedNet::alts`).
#[must_use]
pub(super) fn has_set(input: &DetailedInput, net: usize, pin: usize) -> bool {
    input.nets[net].alts.get(pin).is_some_and(|a| !a.is_empty())
}

/// The shapes of the preferred access via of every pin that has a set of points, as the store
/// holds them, in net order.
fn set_keys(orig: &DetailedInput) -> Vec<Key> {
    let init = (
        0,
        Owner::FloatingPower,
        Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 0, y: 0 },
        },
    );
    let pins_of =
        |k: usize| (0..orig.nets[k].terminals.len()).filter(move |&p| has_set(orig, k, p));
    craft_kernel::csr_by_rows(
        orig.nets.len(),
        init,
        |k| {
            pins_of(k)
                .map(|p| {
                    orig.nets[k].terminals[p]
                        .via
                        .and_then(|v| orig.vias.get(v as usize))
                        .map_or(0, |v| u32::try_from(v.pieces.len()).unwrap_or(0))
                })
                .sum()
        },
        |k, row| {
            let keys =
                pins_of(k).flat_map(|p| access_keys(orig, k as u32, &orig.nets[k].terminals[p]));
            for (slot, key) in row.iter_mut().zip(keys) {
                *slot = key;
            }
        },
    )
    .map_or_else(Vec::new, |c| c.items)
}

/// The shapes of the preferred vias of the pins that have a set of points leave `fixed`.
fn drop_preferred_vias(fixed: &mut Vec<sc_drc::Shape>, input: &DetailedInput) {
    let mut out = set_keys(input);
    craft_kernel::sort_by_key(&mut out, |k| *k);
    let keep = craft_kernel::compact(fixed.len(), |i| {
        let s = &fixed[i];
        out.binary_search(&(s.layer, s.owner, s.rect)).is_err()
    });
    let kept = craft_kernel::map_range(keep.len(), |k| fixed[keep[k] as usize]);
    *fixed = kept;
}

/// Makes the access via of every pin that has a set of points metal of its net for the repair:
/// the shapes of the preferred via leave `fixed` (the store holds them as the reservation) and
/// the via of the point the pin ended at (`input`) joins the
/// vias of the route, so the repair rips it with the net and adds the one of the next point.
///
/// Parallel: the keys come from `csr_by_rows` and are sorted by the kernel's sort, the shapes
/// to keep are found by `compact` and gathered by `map_range`, the vias are added per chunk of
/// nets. Memory: the gathered copy of `fixed` exists next to the old one while it is made (two
/// times the shapes, 40 bytes each), then the old one is dropped.
fn access_into_routes(
    fixed: &mut Vec<sc_drc::Shape>,
    input: &DetailedInput,
    routes: &mut [RoutedNet],
    phases: &crate::access::Phased,
) {
    phases.serial("swap_access", || {
        drop_preferred_vias(fixed, input);
        craft_kernel::for_chunks_mut(routes, 1 << 10, |start, chunk| {
            for (j, r) in chunk.iter_mut().enumerate() {
                let k = start + j;
                for (p, t) in input.nets[k].terminals.iter().enumerate() {
                    if has_set(input, k, p)
                        && let Some(v) = t.via
                    {
                        r.vias.push(RoutedVia { via: v, at: t.at });
                    }
                }
            }
        });
    });
}

/// Cuts every wire of `r` at the points where another wire of the net ends on it or crosses it
/// or a via of the net has its origin on its layer, then sorts the wires and drops the equal
/// ones. The wires of the reference router (`src/drt`) run between nodes, so a junction is
/// always the end of the wires that meet there; the metal is the same. `pins` are more points
/// (layer and point of a pin on the metal of its layer) that cut a wire that runs through them.
fn split_at_junctions(
    kit: &Kit<'_>,
    input: &DetailedInput,
    r: &mut RoutedNet,
    pins: &[(u8, Point)],
) {
    // The points per layer that cut a wire: ends of wires, origins of vias and pins.
    let mut cuts: Vec<(u8, Point)> = pins.to_vec();
    for w in &r.wires {
        cuts.push((w.layer, w.a));
        cuts.push((w.layer, w.b));
    }
    for v in &r.vias {
        let via = &input.vias[v.via as usize];
        for (l, info) in kit.layers.iter().enumerate() {
            if info.lib == via.bottom || info.lib == via.top {
                cuts.push((l as u8, v.at));
            }
        }
    }
    cuts.extend(crossings(&r.wires));
    // Sorted by layer then column then row (vertical wires), and by layer then row then column.
    let mut by_x: Vec<(u8, i32, i32)> = cuts.iter().map(|&(l, p)| (l, p.x, p.y)).collect();
    let mut by_y: Vec<(u8, i32, i32)> = cuts.iter().map(|&(l, p)| (l, p.y, p.x)).collect();
    by_x.sort_unstable();
    by_x.dedup();
    by_y.sort_unstable();
    by_y.dedup();
    let inside = |v: &[(u8, i32, i32)], l: u8, line: i32, lo: i32, hi: i32| -> Vec<i32> {
        let from = v.partition_point(|&t| t < (l, line, lo + 1));
        v[from..]
            .iter()
            .take_while(|&&t| t.0 == l && t.1 == line && t.2 < hi)
            .map(|t| t.2)
            .collect()
    };
    let mut out: Vec<RoutedWire> = Vec::with_capacity(r.wires.len());
    for w in &r.wires {
        let (lo, hi) = (w.a.min(w.b), w.a.max(w.b));
        let along_y = w.a.x == w.b.x;
        let mid = if along_y {
            inside(&by_x, w.layer, lo.x, lo.y, hi.y)
        } else if w.a.y == w.b.y {
            inside(&by_y, w.layer, lo.y, lo.x, hi.x)
        } else {
            Vec::new()
        };
        let mut from = lo;
        for m in mid {
            let at = if along_y {
                Point { x: lo.x, y: m }
            } else {
                Point { x: m, y: lo.y }
            };
            out.push(RoutedWire {
                layer: w.layer,
                a: from,
                b: at,
            });
            from = at;
        }
        out.push(RoutedWire {
            layer: w.layer,
            a: from,
            b: hi,
        });
    }
    out.sort_unstable();
    out.dedup();
    r.wires = out;
}

/// The points where a wire along x and a wire along y of one layer cross, each in the inside of
/// the other (a meeting at the end of either is a cut already). A sweep along x over the rows of
/// the wires along x that the sweep line is inside of: `O((n + k) log n)` for `n` wires and `k`
/// crossings.
fn crossings(wires: &[RoutedWire]) -> Vec<(u8, Point)> {
    use std::collections::BTreeMap;
    // (layer, x, kind, y low, y high): kind 0 ends a wire along x, 1 asks, 2 starts a wire along x
    // (for the wires along x the y is the row and the other end is carried in `hi`).
    let mut events: Vec<(u8, i32, u8, i32, i32)> = Vec::new();
    for w in wires {
        if w.a.y == w.b.y && w.a.x != w.b.x {
            let (lo, hi) = (w.a.x.min(w.b.x), w.a.x.max(w.b.x));
            events.push((w.layer, lo, 2, w.a.y, hi));
            events.push((w.layer, hi, 0, w.a.y, lo));
        } else if w.a.x == w.b.x && w.a.y != w.b.y {
            events.push((w.layer, w.a.x, 1, w.a.y.min(w.b.y), w.a.y.max(w.b.y)));
        }
    }
    events.sort_unstable();
    let mut out: Vec<(u8, Point)> = Vec::new();
    let mut rows: BTreeMap<i32, u32> = BTreeMap::new();
    let mut layer = u8::MAX;
    for (l, x, kind, a, b) in events {
        if l != layer {
            rows.clear();
            layer = l;
        }
        match kind {
            0 => {
                if let Some(c) = rows.get_mut(&a) {
                    *c -= 1;
                    if *c == 0 {
                        rows.remove(&a);
                    }
                }
            }
            1 => {
                for (&y, _) in rows.range(a + 1..b) {
                    out.push((l, Point { x, y }));
                }
            }
            _ => *rows.entry(a).or_insert(0) += 1,
        }
    }
    out
}

/// The union of the shapes of one net: per layer the rectangles that touch are one, a via joins
/// its two pads. The items are the shapes of the route first, then the terminals from `t0` on.
struct Joined {
    parent: Dsu,
    t0: usize,
}

/// The shapes of `r` joined; reads the routes only, none of the search.
#[allow(clippy::cast_possible_truncation, reason = "shape counts of one net")]
fn join(kit: &Kit<'_>, input: &DetailedInput, terminals: &[Terminal], r: &RoutedNet) -> Joined {
    // Items: (layer, rect).
    let mut items: Vec<(u8, Rect)> = Vec::new();
    let mut joins: Vec<(u32, u32)> = Vec::new();
    for w in &r.wires {
        let hw = kit.layers[usize::from(w.layer)].width / 2;
        items.push((
            w.layer,
            Rect {
                lo: Point {
                    x: w.a.x.min(w.b.x) - hw,
                    y: w.a.y.min(w.b.y) - hw,
                },
                hi: Point {
                    x: w.a.x.max(w.b.x) + hw,
                    y: w.a.y.max(w.b.y) + hw,
                },
            },
        ));
    }
    for v in &r.vias {
        let via = &input.vias[v.via as usize];
        let mut first = None;
        for (l, info) in kit.layers.iter().enumerate() {
            if info.lib != via.bottom && info.lib != via.top {
                continue;
            }
            if let Some(pad) = window::via_pad(input, v.via, info.lib, v.at) {
                let id = items.len() as u32;
                items.push((l as u8, pad));
                if let Some(f) = first {
                    joins.push((f, id));
                }
                first = Some(id);
            }
        }
    }
    let t0 = items.len();
    for t in terminals {
        items.push((t.layer, Rect { lo: t.at, hi: t.at }));
    }
    let mut j = Joined {
        parent: Dsu::new(items.len()),
        t0,
    };
    for (a, b) in joins {
        j.parent.union(a, b);
    }
    let mut order: Vec<u32> = (0..items.len() as u32).collect();
    order.sort_unstable_by_key(|&i| (items[i as usize].0, items[i as usize].1.lo.x, i));
    for (s, &i) in order.iter().enumerate() {
        let (li, ri) = items[i as usize];
        for &j2 in &order[s + 1..] {
            let (lj, rj) = items[j2 as usize];
            if lj != li || rj.lo.x > ri.hi.x {
                break;
            }
            if rj.lo.y <= ri.hi.y && ri.lo.y <= rj.hi.y {
                j.parent.union(i, j2);
            }
        }
    }
    j
}

/// True when the shapes of `r` connect all the terminals of `net`.
#[allow(clippy::cast_possible_truncation, reason = "shape counts of one net")]
fn connected(kit: &Kit<'_>, input: &DetailedInput, terminals: &[Terminal], r: &RoutedNet) -> bool {
    if terminals.len() < 2 {
        return true;
    }
    let mut j = join(kit, input, terminals, r);
    let t0 = j.t0;
    let n = j.parent.len();
    let root = j.parent.find(t0 as u32);
    (t0..n).all(|k| j.parent.find(k as u32) == root)
}

/// `r` without the wires and vias that no terminal reaches: the metal of `has_dangling`, taken
/// out. The shapes that stay are those of the parts of `r` that hold a terminal.
#[allow(clippy::cast_possible_truncation, reason = "shape counts of one net")]
fn prune_unjoined(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    r: &RoutedNet,
) -> RoutedNet {
    let mut j = join(kit, input, terminals, r);
    let (t0, n) = (j.t0, j.parent.len());
    let mut roots: Vec<u32> = (t0..n).map(|k| j.parent.find(k as u32)).collect();
    roots.sort_unstable();
    let reached = |j: &mut Joined, item: u32| roots.binary_search(&j.parent.find(item)).is_ok();
    let wires = r
        .wires
        .iter()
        .enumerate()
        .filter(|&(i, _)| reached(&mut j, i as u32))
        .map(|(_, w)| *w)
        .collect();
    // The pads of the vias come after the wires, in the order of the vias, one per layer of a
    // via that has a pad there (`join`).
    let mut next = r.wires.len() as u32;
    let mut vias = Vec::new();
    for v in &r.vias {
        let via = &input.vias[v.via as usize];
        let mut first = None;
        for info in &kit.layers {
            if (info.lib == via.bottom || info.lib == via.top)
                && window::via_pad(input, v.via, info.lib, v.at).is_some()
            {
                first.get_or_insert(next);
                next += 1;
            }
        }
        if first.is_none_or(|f| reached(&mut j, f)) {
            vias.push(*v);
        }
    }
    RoutedNet { wires, vias }
}

/// True when a shape of `r` is joined to none of the terminals: metal that leads nowhere.
#[allow(clippy::cast_possible_truncation, reason = "shape counts of one net")]
fn has_dangling(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    r: &RoutedNet,
) -> bool {
    if terminals.len() < 2 {
        return false;
    }
    let mut j = join(kit, input, terminals, r);
    let (t0, n) = (j.t0, j.parent.len());
    let mut roots: Vec<u32> = (t0..n).map(|k| j.parent.find(k as u32)).collect();
    roots.sort_unstable();
    (0..t0).any(|k| {
        let root = j.parent.find(k as u32);
        roots.binary_search(&root).is_err()
    })
}
