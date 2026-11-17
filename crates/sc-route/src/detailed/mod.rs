//! The first detailed routing pass, one window at a time.
//!
//! The method is the sparse grid graph and the minimum-area-captured search of Dr. CU (G. Chen,
//! C.-W. Pui, H. Li, E. F. Y. Young, IEEE TCAD 2020, doi 10.1109/TCAD.2019.2927542), on windows
//! of `GCell`s with colours as in `TritonRoute` (A. B. Kahng, L. Wang, B. Xu, IEEE TCAD 2021, doi
//! 10.1109/TCAD.2020.3003234): a window routes as soon as the windows within its reach that have
//! a lower colour are done, and it reads their results.
//!
//! - `prep`: the windows by cost, the colours, the pieces of each net and where they cross a
//!   window edge.
//! - `graph`: the graph of one window and its conflict marks.
//! - `window`: the routing of one window.
//!
//! **Parallel.** Per net the guide and the pieces; per window the routing, in a dependency order (`sc_kernel::try_map_deps`: no barrier between
//! colours, the costliest released window first on the releasing thread); per net the connectivity check. The serial parts are the split and the colours of
//! the windows and the sort of pieces into windows, small beside the routing. The result does not
//! depend on the thread count: every unit reads the input and the results of its lower-coloured neighbours, and the
//! outputs land in slots by index. Peak memory beyond the input is the guides and the pieces,
//! the routed wires, and threads times the largest window graph.

#![allow(
    clippy::items_after_statements,
    clippy::cast_possible_truncation,
    reason = "net, window and crossing counts below 2^31 of a pass"
)]

pub mod counters;
pub(crate) mod flows;
pub(crate) mod graph;
pub(crate) mod initdr;
pub(crate) mod prep;
pub mod repair;
pub mod saved;
pub mod strategy;
pub(crate) mod window;

use crate::rows::RowUnits;
use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_core::geom::{Point, Rect};
use sc_drc::Tech;
use sc_drc::rules::Side;
use sc_drc::{Owner, Store};
use sc_kernel::{Job, sort_by_key};

use self::graph::{Kit, LayerInfo, PairVia};
use self::prep::{Crossing, NetGuide, Piece};
use self::window::{Context, WindowOut, route_window};
use crate::access::{AccessVia, Phased};
use crate::codes::{NO_LAYER_VIA, NOT_ALTERNATING, WRONG_WAY_OFF, WRONG_WAY_RULES};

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
    /// The wires of its guide.
    pub wires: Vec<GWire>,
    /// The vias of its guide.
    pub vias: Vec<GGuideVia>,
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
    /// The vias a route may use.
    pub vias: Vec<AccessVia>,
    /// The nets.
    pub nets: Vec<DetailedNet>,
}

/// The knobs of a pass; see `RouteDetailedKnobs`.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per knob of the pass"
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetailedOptions {
    /// The cost a window may hold before it is split.
    pub window_cost: u32,
    /// The least side of a window, in `GCell`s.
    pub window_min: u32,
    /// The `GCell`s a search may go beyond the box of its piece.
    pub margin: u32,
    /// The price of a via, in track pitches.
    pub via_cost: u32,
    /// The price of a wire step or via into a short.
    pub short_cost: u32,
    /// The price of a wire step or via within spacing of another owner.
    pub spacing_cost: u32,
    /// The price of a via whose pad faces metal of its own net across a gap under the spacing.
    pub gap_cost: u32,
    /// The extra length factor of wire outside the guide.
    pub outside_guide: u32,
    /// The price of a segment that cannot meet the minimum area.
    pub min_area_cost: u32,
    /// The length factor of wrong-way wire on one-direction layers (steps against the direction
    /// and stubs from off-track points); 0 switches wrong-way wiring off.
    pub wrong_way_factor: u32,
    /// Wrong-way steps at every this many coordinates on a track of the layer above (at least 1).
    pub wrong_way_every: u32,
    /// Wrong-way steps at every coordinate within this many coordinates and tracks of a terminal.
    pub wrong_way_near: u32,
    /// Let the route end a pin at any of its access points (`DetailedNet::alts`).
    pub access_points: bool,
    /// The price of ending a pin at a point other than the preferred one, in pitches.
    pub access_cost: u32,
    /// Let the repair choose the point of a pin again when it rips a net in a window (needs
    /// `access_points`).
    pub repair_access: bool,
    /// Mark the line-end and corner regions of shapes as spacing conflicts.
    pub line_ends: bool,
    /// Price the vias at the ends of a short run inside a path.
    pub gap_hops: bool,
    /// The last row of the table of the repair that runs (`strategy::TABLE`); 0 runs the first
    /// pass only.
    pub iterations: u32,
    /// Transition only: make the first routes in windows by cost (the earlier first pass) and
    /// start the repair at row 1, instead of routing row 0 of the table in clips. Off by
    /// default; removed with the windows.
    pub window_first_pass: bool,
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

/// The counts of a pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetailedStats {
    /// The windows.
    pub windows: u64,
    /// The colours.
    pub colours: u64,
    /// The pieces of nets.
    pub pieces: u64,
    /// The searches.
    pub searches: u64,
    /// Nodes taken from the queues.
    pub pops: u64,
    /// The crossings of window edges.
    pub crossings: u64,
    /// The most nodes of a window.
    pub max_nodes: u64,
    /// The most search states of a window.
    pub max_states: u64,
    /// Pieces whose search found no path.
    pub failed_pieces: u64,
    /// The windows of the first pass that needed more search states than a window may hold
    /// (`RTE0040`); their nets are open.
    pub too_large_windows: u64,
    /// Wire ends extended for the minimum area.
    pub extended: u64,
    /// Searches of the check and reroute loop of the first pass (also in `searches`).
    pub queue_searches: u64,
    /// Pieces whose metal the loop replaced.
    pub queue_changed: u64,
    /// The most times one piece was routed in the loop (at most the reroutes of the first row less one).
    pub queue_most_tries: u32,
    /// Alternative access points offered to the searches (valid against the fixed shapes).
    pub alt_points: u64,
    /// Alternative access points left out: their via breaks a rule against the fixed shapes or
    /// a via an earlier pin took.
    pub alt_rejected: u64,
    /// Pins that ended at a point other than the preferred one.
    pub alt_taken: u64,
    /// Pins whose preferred point is off the tracks (not a track of its layer and of a neighbour),
    /// and of those the pins that ended at another point.
    pub off_grid_pins: u64,
    /// See `off_grid_pins`.
    pub off_grid_moved: u64,
    /// Of the off-grid pins, those with another point on the graph to end at.
    pub off_grid_alt: u64,
}

/// What a pass gives.
#[derive(Clone, Debug, Default)]
pub struct DetailedResult {
    /// The routes, by the order of the input's nets.
    pub routes: Vec<RoutedNet>,
    /// The nets whose terminals the routes leave apart, by index into the input, ascending.
    pub opens: Vec<u32>,
    /// The counts.
    pub stats: DetailedStats,
    /// The repair, per iteration.
    pub repair: repair::RepairReport,
    /// The counters of the first pass.
    pub first: counters::Counters,
    /// The resident set and its peak in KiB after the first pass.
    pub rss_first: (u64, u64),
    /// The notes of the pass, in layer order.
    pub notes: Vec<Diagnostic>,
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

/// The via of each pair of neighbouring layers: legal enclosure first, then a `DEFAULT` via,
/// then the pad nearest the wire on both layers, then the order of the list. The pad runs along
/// each layer, so that a via on two neighbouring tracks stays clear of the next one.
///
/// # Errors
/// `RTE0020` for a pair with no via at all.
#[allow(clippy::cast_possible_truncation, reason = "few vias")]
fn choose_vias(input: &DetailedInput, tech: &Tech) -> Result<Vec<PairVia>, Diagnostic> {
    let mut out = Vec::new();
    for pair in input.layers.windows(2) {
        let (lo, hi) = (&pair[0], &pair[1]);
        let mut best: Option<((bool, bool, i64, usize), PairVia)> = None;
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
            let score = (
                !legal,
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
fn kit_of<'a>(
    input: &'a DetailedInput,
    pairs: Vec<PairVia>,
    tech: &'a Tech,
    options: &DetailedOptions,
    notes: &mut Vec<Diagnostic>,
) -> Result<Kit<'a>, Diagnostic> {
    let (ends, hops) = (options.line_ends, options.gap_hops);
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
    for (l, x) in input.layers.iter().enumerate() {
        let along = [l.checked_sub(1), (l + 1 < n).then_some(l + 1)]
            .into_iter()
            .flatten()
            .map(|o| pitch(&input.layers[o].tracks))
            .filter(|&p| p > 0)
            .min()
            .unwrap_or(1);
        let pad_along = |r: Rect| {
            if x.horizontal { r.width() } else { r.height() }
        };
        let pad = [
            pairs.get(l).map(|p| pad_along(p.bottom)),
            l.checked_sub(1).map(|o| pad_along(pairs[o].top)),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
        let need = tech.min_area(usize::from(x.lib)).map_or(0, |a| {
            let w = i64::from(x.width.max(1));
            (((a + w - 1) / w) - pad).max(0) as i32
        });
        let p = i64::from(pitch(&x.tracks));
        if p > 0 {
            smallest = smallest.min(p);
        }
        // Wrong-way steps: a layer whose polygons must be rectangles (`LEF58_RECTONLY`) has none.
        // A layer with line-end rules has none (a step would need its own arrival class for the
        // end rules), and a layer with width or spacing rules for wires against its direction
        // has none (neither the checker nor the marks check them); each is a note.
        let lib = usize::from(x.lib);
        let rect_only = tech.layers.get(lib).is_some_and(|t| t.rect_only);
        let end_rules = ends && graph::has_end_rules(tech, lib);
        let wrong_rules = tech
            .layers
            .get(lib)
            .is_some_and(|t| t.wrong_direction_rules);
        let wanted = options.wrong_way_factor > 0 && n > 1 && !rect_only;
        let name = tech.layers.get(lib).map_or("?", |t| t.name.as_str());
        if wanted && end_rules {
            notes.push(Diagnostic::new(
                WRONG_WAY_OFF,
                format!("wrong-way wiring is off on layer {name}: the layer has line-end rules"),
            ));
        }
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
            need,
            along_pitch: along,
            wrong_way: wanted && !end_rules && !wrong_rules,
        });
    }
    Ok(Kit {
        layers,
        pairs,
        xs: &input.xs,
        ys: &input.ys,
        pitch: if smallest == i64::MAX { 1 } else { smallest },
        tech,
        ends,
        hops,
        ww: graph::WrongWay {
            every: options.wrong_way_every.max(1),
            near: options.wrong_way_near,
        },
        extent: via_extent(input),
    })
}

/// A window of a pass: its rectangle and colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlannedWindow {
    /// The rectangle.
    pub rect: Rect,
    /// The colour: windows of one colour run in parallel.
    pub colour: u32,
}

/// The windows a pass would run, in key order.
///
/// # Errors
/// As [`route`], before any routing.
pub fn window_plan(
    input: &DetailedInput,
    store: &Store,
    options: &DetailedOptions,
) -> Result<Vec<PlannedWindow>, Diagnostic> {
    let pairs = choose_vias(input, store.tech())?;
    let kit = kit_of(input, pairs, store.tech(), options, &mut Vec::new())?;
    let guides: Vec<NetGuide> = input.nets.iter().map(|n| prep::guide_of(&kit, n)).collect();
    let cost = prep::cost_grid(&kit, &guides, store)?;
    let (mut windows, of) = prep::split_windows(
        &kit,
        &cost,
        u64::from(options.window_cost),
        options.window_min,
    );
    prep::colour(&kit, &mut windows, &of)?;
    Ok(windows
        .iter()
        .map(|w| PlannedWindow {
            rect: w.rect,
            colour: w.colour,
        })
        .collect())
}

/// Routes `input` around the shapes of `store` (fixed shapes and the access vias), then repairs
/// the violations for at most `options.iterations` iterations. Each window reads a local engine
/// of the polygons around it; only the repair builds one engine of every shape, after the first
/// pass, from the shapes of the store and the routes.
///
/// # Errors
/// `KRN0003` when `job` is cancelled, `RTE0020` or `RTE0021` for a library without what the search
/// needs.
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
/// (the first pass is iteration 0): one call per iteration, in order, at any thread count.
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
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "the phases of a pass in order; the inputs and the two callbacks"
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
    // The search memories of the windows are freed when the step ends, however it ends.
    let _release = window::release_at_end();
    let tech_arc = store.tech().clone();
    let tech: &Tech = &tech_arc;
    let phases = Phased(live);
    let resumed = match io.resume {
        Some(bytes) => {
            let (picks, carried) = saved::decode(bytes, input)?;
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
            Some((picks, carried))
        }
        None => None,
    };
    let pairs = choose_vias(input, tech)?;
    let mut notes = Vec::new();
    let kit = kit_of(input, pairs, tech, options, &mut notes)?;
    let ids: Vec<(usize, usize)> = (0..input.nets.len())
        .step_by(1 << 10)
        .map(|s| (s, (s + (1 << 10)).min(input.nets.len())))
        .collect();
    let guides: Vec<Vec<NetGuide>> = phases.map("guides", &ids, |_, &(s, e)| {
        Ok(input.nets[s..e]
            .iter()
            .map(|n| prep::guide_of(&kit, n))
            .collect())
    })?;
    let guides: Vec<NetGuide> = guides.into_iter().flatten().collect();
    let (mut routes, picks, stats, first) = if let Some((picks, _)) = &resumed {
        // The windows do not run: the picks come from the file and the repair builds the routes.
        (
            vec![RoutedNet::default(); input.nets.len()],
            picks.clone(),
            DetailedStats::default(),
            counters::Counters::default(),
        )
    } else if !options.window_first_pass {
        // Row 0 of the repair makes the first routes: the store holds the access vias only.
        (
            vec![RoutedNet::default(); input.nets.len()],
            Vec::new(),
            DetailedStats::default(),
            counters::Counters::default(),
        )
    } else {
        let cost = prep::cost_grid(&kit, &guides, &store)?;
        let (mut windows, of) = phases.serial("windows", || {
            prep::split_windows(
                &kit,
                &cost,
                u64::from(options.window_cost),
                options.window_min,
            )
        });
        drop(cost);
        let (neighbours, colours) = prep::colour(&kit, &mut windows, &of)?;
        // The pieces and the crossings of each net.
        let parts = phases.map("pieces", &ids, |_, &(s, e)| {
            job.check()?;
            Ok((s..e)
                .map(|k| prep::pieces_of(&kit, k as u32, &guides[k], &of))
                .collect::<Vec<_>>())
        })?;
        let mut crossings: Vec<Crossing> = Vec::new();
        let mut flat: Vec<Piece> = Vec::new();
        for part in parts {
            for mut np in part {
                let first = crossings.len() as u32;
                for p in &mut np.pieces {
                    for c in &mut p.crosses {
                        *c += first;
                    }
                }
                crossings.append(&mut np.crossings);
                flat.append(&mut np.pieces);
            }
        }
        // The pieces per window, smallest first (Dr. CU, batch with small nets first).
        sort_by_key(&mut flat, |p| {
            let net = &input.nets[p.net as usize];
            let points = p.pins.iter().map(|&t| net.terminals[t as usize].at).chain(
                p.crosses
                    .iter()
                    .map(|&c| prep::cross_centre(&kit, crossings[c as usize])),
            );
            let (mut lo, mut hi) = (
                Point {
                    x: i32::MAX,
                    y: i32::MAX,
                },
                Point {
                    x: i32::MIN,
                    y: i32::MIN,
                },
            );
            for q in points {
                lo = Point {
                    x: lo.x.min(q.x),
                    y: lo.y.min(q.y),
                };
                hi = Point {
                    x: hi.x.max(q.x),
                    y: hi.y.max(q.y),
                };
            }
            let half_perimeter =
                i64::from(hi.x) - i64::from(lo.x) + i64::from(hi.y) - i64::from(lo.y);
            // Pieces that only pass through keep their track when they go first: they cannot move
            // their ends, and a straight wire is no obstacle the short nets cannot route around.
            (
                p.window,
                !p.pins.is_empty(),
                half_perimeter,
                p.net,
                p.lo,
                p.hi,
            )
        });
        let mut range = vec![(0u32, 0u32); windows.len()];
        let mut s = 0usize;
        while s < flat.len() {
            let w = flat[s].window;
            let mut e = s;
            while e < flat.len() && flat[e].window == w {
                e += 1;
            }
            range[w as usize] = (s as u32, e as u32);
            s = e;
        }
        // A window starts when every neighbour of a lower colour is done: the colour order of
        // the windows with no barrier, and the same values at any thread count.
        let prices_options = *options;
        job.charge(windows.len() as u64)?;
        let preds: Vec<Vec<u32>> = (0..windows.len())
            .map(|k| {
                neighbours[k]
                    .iter()
                    .copied()
                    .filter(|&o| windows[o as usize].colour < windows[k].colour)
                    .collect()
            })
            .collect();
        let results: Vec<WindowOut> = {
            // One unit per window, named by its lower left corner in um, opened in the worker: O(1)
            // per window. The count of the closed windows goes out from the worker that closes one;
            // `Live::progress` thins it and keeps the last.
            let total = windows.len() as u64;
            let _p = live.phase_total("route", total);
            let closed = std::sync::atomic::AtomicU64::new(0);
            sc_kernel::try_map_deps(
                &preds,
                |k| u64::from(range[k].1 - range[k].0),
                |k, earlier: &[&WindowOut]| {
                    job.check()?;
                    let w = windows[k];
                    let _unit = live.unit(&format!(
                        "{},{} \u{b5}m",
                        rows.um(f64::from(w.rect.lo.x)).round(),
                        rows.um(f64::from(w.rect.lo.y)).round()
                    ));
                    let (s, e) = range[k];
                    let earlier: Vec<&WindowOut> = earlier.to_vec();
                    // The shapes around the window, whole polygons, in an engine of their own: the
                    // marks equal those of one engine of every shape. Memory: the polygons that meet
                    // the window and its halo, held while the window is routed.
                    // The polygons a via at a point of the window can meet: the halo past the via.
                    let reach = window::grown(w.rect, tech.max_halo().saturating_add(kit.extent));
                    let released = released_vias(input, &earlier);
                    let local = store.local_engine_without(reach, &released)?;
                    let cx = Context {
                        released: &released,
                        store: &store,
                        local: &local,
                        reach,
                        earlier,
                        crossings: &crossings,
                    };
                    let out = route_window(
                        &kit,
                        input,
                        &prices_options,
                        &w,
                        &flat[s as usize..e as usize],
                        &cx,
                    );
                    let n = closed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    live.progress(n, total);
                    Ok(out)
                },
            )?
        };
        // The routes per net: window order, then the order inside a window, then sorted.
        let mut stats = DetailedStats {
            windows: windows.len() as u64,
            colours: u64::from(colours),
            pieces: flat.len() as u64,
            crossings: crossings.len() as u64,
            ..DetailedStats::default()
        };
        let mut routes: Vec<RoutedNet> = vec![RoutedNet::default(); input.nets.len()];
        let mut picks: Vec<window::Pick> = Vec::new();
        let mut first = counters::Counters::default();
        for r in &results {
            first.merge(&r.ctr);
            stats.searches += r.searches;
            stats.pops += r.pops;
            stats.max_nodes = stats.max_nodes.max(r.nodes);
            stats.max_states = stats.max_states.max(r.states);
            stats.failed_pieces += r.failed.len() as u64;
            stats.too_large_windows += u64::from(r.too_large);
            stats.extended += r.extended;
            stats.queue_searches += r.queue_searches;
            stats.queue_changed += r.queue_changed;
            stats.queue_most_tries = stats.queue_most_tries.max(r.queue_most_tries);
            stats.alt_points += r.alt_points;
            stats.alt_rejected += r.alt_rejected;
            stats.alt_taken += r.chosen.len() as u64;
            stats.off_grid_pins += r.off_grid.len() as u64;
            stats.off_grid_alt += r.off_grid_alt;
            stats.off_grid_moved += r
                .chosen
                .iter()
                .filter(|c| r.off_grid.binary_search(&(c.net, c.pin)).is_ok())
                .count() as u64;
            picks.extend_from_slice(&r.chosen);
            let (mut wf, mut vf) = (0usize, 0usize);
            for (k, &net) in r.nets.iter().enumerate() {
                let (we, ve) = r.ends[k];
                let o = &mut routes[net as usize];
                o.wires.extend_from_slice(&r.wires[wf..we as usize]);
                o.vias.extend_from_slice(&r.vias[vf..ve as usize]);
                wf = we as usize;
                vf = ve as usize;
            }
        }
        drop(results);
        (routes, picks, stats, first)
    };
    let repairs = options.iterations > 0 || !options.window_first_pass;
    let guides = if repairs {
        guides
    } else {
        drop(guides);
        Vec::new()
    };
    // The pins that ended at another point: from here on their terminal is that point, and the
    // store holds its via instead of the preferred one.
    let chosen_input = if picks.is_empty() {
        None
    } else {
        Some(with_picks(input, &picks, &phases)?)
    };
    let orig = input;
    let input = chosen_input.as_ref().unwrap_or(input);
    let rss_first = counters::resident_kib();
    let mut report = repair::RepairReport::default();
    // The terminals the repair ended at, per net; empty where the input's stand.
    let mut final_terms: Vec<Vec<Terminal>> = Vec::new();
    if repairs {
        let sets = options.access_points && options.repair_access;
        // The steps against the direction of a layer lie on every track in the repair, as in the
        // reference; the first pass keeps them sparse.
        let repair_kit = graph::Kit {
            ww: graph::WrongWay { every: 1, ..kit.ww },
            ..kit.clone()
        };
        let r = repair::Repair {
            live,
            rows,
            kit: &repair_kit,
            input,
            sets: orig,
            guides: &guides,
            options,
        };
        // The repair checks on one engine of the fixed shapes and the routes.
        let carry_resumes = resumed.is_some();
        let mut fixed = store.into_shapes();
        if sets {
            // A resumed run holds the access vias in the saved metal.
            if carry_resumes {
                phases.serial("swap_access", || drop_preferred_vias(&mut fixed, orig));
            } else {
                access_into_routes(&mut fixed, orig, input, &mut routes, &phases);
            }
        } else {
            swap_access_vias(&mut fixed, orig, &picks, &phases);
        }
        let mut carry = repair::Carry::default();
        if let Some((_, c)) = resumed {
            carry.resume = Some(c);
        }
        let has_save = io.save.is_some();
        let mut write = |c: &saved::Carried| -> Result<(), Diagnostic> {
            match io.save.as_mut() {
                Some(save) => save(c.row, &saved::encode(&picks, c)),
                None => Ok(()),
            }
        };
        if has_save {
            carry.save = Some(&mut write);
        }
        let (kept, terms, rep) =
            r.run(&tech_arc, fixed, routes, job, &phases, on_iter, &mut carry)?;
        routes = kept;
        final_terms = terms;
        report = rep;
    }
    drop(guides);
    // Access vias, and the canonical order, per net.
    let net_ids: Vec<u32> = (0..input.nets.len() as u32).collect();
    let chunks: Vec<&[u32]> = net_ids.chunks(1 << 12).collect();
    let routes_ref: &[RoutedNet] = &routes;
    let terms_ref: &[Vec<Terminal>] = &final_terms;
    let tidy = phases.map("tidy", &chunks, |_, c| {
        Ok(c.iter()
            .map(|&k| {
                let mut r = routes_ref[k as usize].clone();
                let terminals = repair::terminals_now(terms_ref, input, k as usize);
                for t in terminals {
                    if let Some(v) = t.via {
                        r.vias.push(RoutedVia { via: v, at: t.at });
                    }
                }
                r.wires.sort_unstable();
                r.wires.dedup();
                r.vias.sort_unstable();
                r.vias.dedup();
                let open = !connected(&kit, input, terminals, &r);
                (r, open)
            })
            .collect::<Vec<_>>())
    })?;
    drop(routes);
    let mut routes = Vec::with_capacity(input.nets.len());
    let mut opens = Vec::new();
    for (k, (r, open)) in tidy.into_iter().flatten().enumerate() {
        routes.push(r);
        if open {
            opens.push(k as u32);
        }
    }
    if stats.too_large_windows > 0 {
        notes.push(Diagnostic::new(
            crate::codes::WINDOW_TOO_LARGE,
            format!(
                "{} windows of the first pass need more search states than a window may hold; their nets are open",
                stats.too_large_windows
            ),
        ));
    }
    Ok(DetailedResult {
        routes,
        opens,
        stats,
        repair: report,
        first,
        rss_first,
        notes,
    })
}

/// The shapes the preferred vias of the pins that the `earlier` windows took to another point
/// held, sorted: the reservation of a preferred via against other nets ends when its net is
/// routed `[@tritonroute21, ms p. 8]`, so a later window reads none of them.
fn released_vias(input: &DetailedInput, earlier: &[&window::WindowOut]) -> Vec<sc_drc::Shape> {
    let mut released: Vec<sc_drc::Shape> = Vec::new();
    let mut moved: Vec<(u32, u32)> = Vec::new();
    for e in earlier {
        for c in &e.chosen {
            let net = &input.nets[c.net as usize];
            let pref = net.terminals[c.pin as usize];
            if pref != c.at {
                released.extend(window::via_shapes(input, net.id, &pref));
                moved.push((c.net, c.pin));
            }
        }
    }
    // A shape that a pin of the same net that stays still holds (two pins of a net on one pad) is
    // not released.
    let mut kept: Vec<sc_drc::Shape> = Vec::new();
    for net in moved
        .iter()
        .map(|m| m.0)
        .collect::<std::collections::BTreeSet<_>>()
    {
        let n = &input.nets[net as usize];
        for (pin, t) in n.terminals.iter().enumerate() {
            if !moved.contains(&(net, pin as u32)) {
                kept.extend(window::via_shapes(input, n.id, t));
            }
        }
    }
    kept.sort_unstable();
    released.retain(|s| kept.binary_search(s).is_err());
    released.sort_unstable();
    released.dedup();
    released
}

/// The input of the steps after the windows: the nets with the terminal of each pin in `picks`
/// at the point the route chose. The guides are not carried (the repair takes them apart).
///
/// Parallel: the picks are sorted by net and pin by the kernel's sort, and the nets are made in
/// tasks cut by their terminal count (`cost_ranges`), so one large net does not stall a task.
/// Memory beyond the input: this second copy holds the terminals of every net (their count
/// times the size of a `Terminal`, 16 bytes each, plus a header per net) until the end of the
/// pass; the alternative points and the guides are not copied.
fn with_picks(
    input: &DetailedInput,
    picks: &[window::Pick],
    phases: &crate::access::Phased,
) -> Result<DetailedInput, Diagnostic> {
    let mut sorted = picks.to_vec();
    sc_kernel::sort_by_key(&mut sorted, |p| (p.net, p.pin));
    // The terminals per net, as the cost of a net; a count that does not fit 32 bits is cut by
    // net count instead.
    let offsets = sc_kernel::row_offsets(input.nets.len(), |k| {
        u32::try_from(input.nets[k].terminals.len()).unwrap_or(u32::MAX)
    });
    let ranges = match offsets {
        Some(o) => sc_kernel::cost_ranges(&o),
        None => (0..input.nets.len())
            .step_by(1 << 12)
            .map(|s| s..(s + (1 << 12)).min(input.nets.len()))
            .collect(),
    };
    let parts = phases.map("picks", &ranges, |_, r| {
        Ok(r.clone()
            .map(|k| {
                let n = &input.nets[k];
                let mut terminals = n.terminals.clone();
                let from = sorted.partition_point(|p| (p.net as usize) < k);
                for p in sorted[from..].iter().take_while(|p| p.net as usize == k) {
                    terminals[p.pin as usize] = p.at;
                }
                DetailedNet {
                    id: n.id,
                    terminals,
                    alts: Vec::new(),
                    wires: Vec::new(),
                    vias: Vec::new(),
                }
            })
            .collect::<Vec<_>>())
    })?;
    Ok(DetailedInput {
        xs: input.xs.clone(),
        ys: input.ys.clone(),
        layers: input.layers.clone(),
        vias: input.vias.clone(),
        nets: parts.into_iter().flatten().collect(),
    })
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

/// The rows of the keys of a via per pick: `which` 0 the preferred via of the pin, 1 the via of
/// the point it ended at.
fn pick_keys(input: &DetailedInput, picks: &[window::Pick], which: u8) -> Vec<Key> {
    let of = |p: &window::Pick| {
        if which == 0 {
            input.nets[p.net as usize].terminals[p.pin as usize]
        } else {
            p.at
        }
    };
    let init = (
        0,
        Owner::FloatingPower,
        Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 0, y: 0 },
        },
    );
    sc_kernel::csr_by_rows(
        picks.len(),
        init,
        |k| {
            let t = of(&picks[k]);
            t.via
                .and_then(|v| input.vias.get(v as usize))
                .map_or(0, |v| u32::try_from(v.pieces.len()).unwrap_or(0))
        },
        |k, row| {
            for (slot, key) in row
                .iter_mut()
                .zip(access_keys(input, picks[k].net, &of(&picks[k])))
            {
                *slot = key;
            }
        },
    )
    .map_or_else(Vec::new, |c| c.items)
}

/// Takes the shapes of the preferred access via of each pin of `picks` out of `fixed` and puts
/// the shapes of the via of the point it ended at in. The store holds the preferred vias as
/// obstacles while the windows route: a reservation of the point against other nets.
///
/// Parallel: the keys come from `csr_by_rows`, they are sorted by the kernel's sort, and the
/// shapes to keep are found by `compact` and gathered by `map_range`. Memory: the gathered
/// copy of `fixed` exists next to the old one while it is made (two times the shapes, 40 bytes
/// each), then the old one is dropped.
fn swap_access_vias(
    fixed: &mut Vec<sc_drc::Shape>,
    input: &DetailedInput,
    picks: &[window::Pick],
    phases: &crate::access::Phased,
) {
    if picks.is_empty() {
        return;
    }
    phases.serial("swap_access", || {
        let mut out = pick_keys(input, picks, 0);
        sc_kernel::sort_by_key(&mut out, |k| *k);
        let firsts = sc_kernel::compact(out.len(), |i| i == 0 || out[i] != out[i - 1]);
        let mut add = pick_keys(input, picks, 1);
        sc_kernel::sort_by_key(&mut add, |k| *k);
        let add_firsts = sc_kernel::compact(add.len(), |i| i == 0 || add[i] != add[i - 1]);
        let keep = sc_kernel::compact(fixed.len(), |i| {
            let s = &fixed[i];
            out.binary_search(&(s.layer, s.owner, s.rect)).is_err()
        });
        // Every preferred via of a pin that went elsewhere was in the store.
        debug_assert!(
            fixed.len() - keep.len() >= firsts.len(),
            "the preferred via of a pin that took another point is not in the store"
        );
        let mut kept = sc_kernel::map_range(keep.len(), |k| fixed[keep[k] as usize]);
        kept.extend(add_firsts.iter().map(|&i| {
            let (layer, owner, rect) = add[i as usize];
            sc_drc::Shape {
                layer,
                owner,
                rect,
                class: sc_drc::Class::Routed,
            }
        }));
        *fixed = kept;
    });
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
    sc_kernel::csr_by_rows(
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

/// Makes the access via of every pin that has a set of points metal of its net for the repair:
/// the shapes of the preferred via leave `fixed` (the store holds them as the reservation) and
/// the via of the point the pin ended at (`input`, the terminals after the windows) joins the
/// vias of the route, so the repair rips it with the net and adds the one of the next point.
///
/// Parallel: the keys come from `csr_by_rows` and are sorted by the kernel's sort, the shapes
/// to keep are found by `compact` and gathered by `map_range`, the vias are added per chunk of
/// nets. Memory: the gathered copy of `fixed` exists next to the old one while it is made (two
/// times the shapes, 40 bytes each), then the old one is dropped.
/// The shapes of the preferred vias of the pins that have a set of points leave `fixed`.
fn drop_preferred_vias(fixed: &mut Vec<sc_drc::Shape>, orig: &DetailedInput) {
    let mut out = set_keys(orig);
    sc_kernel::sort_by_key(&mut out, |k| *k);
    let keep = sc_kernel::compact(fixed.len(), |i| {
        let s = &fixed[i];
        out.binary_search(&(s.layer, s.owner, s.rect)).is_err()
    });
    let kept = sc_kernel::map_range(keep.len(), |k| fixed[keep[k] as usize]);
    *fixed = kept;
}

fn access_into_routes(
    fixed: &mut Vec<sc_drc::Shape>,
    orig: &DetailedInput,
    input: &DetailedInput,
    routes: &mut [RoutedNet],
    phases: &crate::access::Phased,
) {
    phases.serial("swap_access", || {
        drop_preferred_vias(fixed, orig);
        sc_kernel::for_chunks_mut(routes, 1 << 10, |start, chunk| {
            for (j, r) in chunk.iter_mut().enumerate() {
                let k = start + j;
                for (p, t) in input.nets[k].terminals.iter().enumerate() {
                    if has_set(orig, k, p)
                        && let Some(v) = t.via
                    {
                        r.vias.push(RoutedVia { via: v, at: t.at });
                    }
                }
            }
        });
    });
}

/// True when the shapes of `r` connect all the terminals of `net`: per layer the rectangles
/// that touch are one, a via joins its two pads. Reads the routes only, none of the search.
#[allow(clippy::cast_possible_truncation, reason = "shape counts of one net")]
fn connected(kit: &Kit<'_>, input: &DetailedInput, terminals: &[Terminal], r: &RoutedNet) -> bool {
    if terminals.len() < 2 {
        return true;
    }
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
    let mut order: Vec<u32> = (0..items.len() as u32).collect();
    order.sort_unstable_by_key(|&i| (items[i as usize].0, items[i as usize].1.lo.x, i));
    for (s, &i) in order.iter().enumerate() {
        let (li, ri) = items[i as usize];
        for &j in &order[s + 1..] {
            let (lj, rj) = items[j as usize];
            if lj != li || rj.lo.x > ri.hi.x {
                break;
            }
            if rj.lo.y <= ri.hi.y && ri.lo.y <= rj.hi.y {
                union(&mut parent, i, j);
            }
        }
    }
    let root = find(&mut parent, t0 as u32);
    (t0..items.len()).all(|k| find(&mut parent, k as u32) == root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Piece;

    fn pad(x: i32, y: i32) -> Terminal {
        Terminal {
            at: Point { x, y },
            layer: 0,
            via: Some(0),
        }
    }

    #[test]
    fn a_pin_taken_to_another_point_releases_its_preferred_via_and_a_pin_at_it_does_not() {
        let rect = |x0: i32, y0: i32, x1: i32, y1: i32| sc_core::geom::Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        };
        let net = |id: u32, t: Terminal| DetailedNet {
            id,
            terminals: vec![t],
            alts: vec![Vec::new()],
            wires: Vec::new(),
            vias: Vec::new(),
        };
        let input = DetailedInput {
            vias: vec![crate::access::AccessVia {
                name: "v".to_owned(),
                default: true,
                bottom: 0,
                cut: 1,
                top: 2,
                pieces: vec![Piece {
                    layer: 0,
                    rect: rect(-50, -50, 50, 50),
                }],
            }],
            nets: vec![net(7, pad(300, 500)), net(9, pad(900, 500))],
            ..DetailedInput::default()
        };
        let out = window::WindowOut {
            chosen: vec![
                window::Pick {
                    net: 0,
                    pin: 0,
                    at: pad(300, 700),
                },
                window::Pick {
                    net: 1,
                    pin: 0,
                    at: pad(900, 500),
                },
            ],
            ..window::WindowOut::default()
        };
        let got = released_vias(&input, &[&out]);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].owner, sc_drc::Owner::Net(7));
        assert_eq!(got[0].rect, rect(250, 450, 350, 550));
    }

    #[test]
    fn a_pad_that_another_pin_of_the_net_still_holds_is_not_released() {
        // Two pins of net 7 on one pad (300, 500); the first moves, the second stays: the pad is
        // still the second's.
        let input = DetailedInput {
            vias: vec![crate::access::AccessVia {
                name: "v".to_owned(),
                default: true,
                bottom: 0,
                cut: 1,
                top: 2,
                pieces: vec![Piece {
                    layer: 0,
                    rect: sc_core::geom::Rect {
                        lo: Point { x: -50, y: -50 },
                        hi: Point { x: 50, y: 50 },
                    },
                }],
            }],
            nets: vec![DetailedNet {
                id: 7,
                terminals: vec![pad(300, 500), pad(300, 500)],
                alts: vec![Vec::new(), Vec::new()],
                wires: Vec::new(),
                vias: Vec::new(),
            }],
            ..DetailedInput::default()
        };
        let out = window::WindowOut {
            chosen: vec![window::Pick {
                net: 0,
                pin: 0,
                at: pad(300, 700),
            }],
            ..window::WindowOut::default()
        };
        assert_eq!(released_vias(&input, &[&out]).len(), 0);
    }
}
