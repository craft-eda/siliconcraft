//! The timer: a graph, its constraints and the values of one scenario.
//!
//! [`Timer::new`] builds everything that does not change between updates: the packed library,
//! the graph, the resolved constraints, the clock network, the endpoints and, with
//! `timing.wire = steiner`, the wire model. [`Timer::update_full`] runs the forward and the
//! backward pass over the whole graph; the readers call it when the state is stale.
//! [`Timer::sync`] (in `incr`) brings a timer up to date with a later epoch of its database:
//! it marks what changed, and the readers then propagate from there only as far as they need.
//!
//! Unconstrained endpoints (no capture clock, `TIM0501`; no launch reaches them, `TIM0505`;
//! only constant nets reach them, `TIM0275`; only clocks of other clock groups reach them,
//! `TIM0510`; only false paths reach them, `TIM0511`) have no slack and never enter the worst or the total negative slack.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use craft_api::diag::Diagnostic;
use craft_db::constraints::IoDir;
use craft_db::{DesignPlacement, Epoch, LibSet, PlacementView, Snapshot};
use craft_kernel::Job;

use crate::checks::flop::{CheckEnv, has_capture_clock};
use crate::checks::latch::{
    Latch, Seeds, behind, changed, clip, initial, latches, monotone, rising, seeds,
};
use crate::checks::{EndKind, Endpoint, Relations};
use crate::codes::{
    ARC_MODEL_BAD, BUFFERED_HOLD_NOT_TIMED, BUFFERED_NETS, BUFFERED_NONE, CHECK_KIND_MISSING,
    CHECK_NOT_DONE, EXC_STATES, FALSE_ONLY, GROUPS_ONLY, INPUT_DELAY_DROPPED, INVARIANT,
    LATCH_LOOP_CLIPPED, LATCH_UNSETTLED, NO_LAUNCH, NO_LIBRARY, TIED_ONLY, UNCONSTRAINED,
};
use crate::cons::clocks::{ClockNet, check_waveforms, trace};
use crate::cons::{ClockCx, Resolved};
use crate::delay::gain::{gain_model, reference_buffer};
use crate::delay::{ArcModel, DelayCalc, DelayMode, PackedLib, calc};
use crate::graph::{ArcKind, Graph, NO_PIN, NONE, Values};
use crate::incr::{IncrStats, Pending};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::para::{BufTable, Estimator, Placed, WireCtx};
use crate::prop::bwd::endpoint_requirements;
use crate::prop::fwd::VFallbacks;
use crate::prop::tags::{ExcState, Origin, Tag, TagTable};
use crate::prop::untimed::{Untimed, untimed_slews};
use crate::prop::wire::{
    Buffered, DriveClasses, NetWire, NoWireIn, Parasitics, SpecIn, WireIn, WireModel, any_placed,
    parasitics, rows_without_wire,
};
use crate::prop::{Arr, Env, NetHop, NetLoad, VInfo, hop_of};
use crate::scenario::{ScenarioState, Views};
use crate::source::netlist::NetlistSource;
use crate::source::{CellModel, ObjRef, PinKind, QueryKind, SrcPin, TimingSource};
use crate::types::{ArcId, El, Rf, Scenario, TagId, VertexId};
use crate::wire::{Fallback, FallbackLog, require_placed};
use sc_steiner::Lut;
use std::sync::Arc;

/// Values by tag: `[el][rf]` for each tag that reaches a vertex.
pub type PerTag = Vec<(TagId, Arr)>;

/// The most endpoint names a note lists.
pub(crate) const LISTED: usize = 10;

/// What a spare slot of the graph is: nothing, held as an input pin of no cell.
pub(crate) const SPARE_INFO: VInfo = VInfo {
    kind: PinKind::CellIn,
    cell: None,
    pin: 0,
};

/// What the time borrowing iteration of latches does after a round.
pub(crate) enum Step {
    /// The round gave the borrows it started from: the values are final.
    Settled,
    /// Another round, with these departures, and the data pins whose late departure was
    /// clipped at the end of its window in this step (`TIM0508`).
    Round(Seeds, Vec<u32>),
    /// The last round allowed: its values stand, and the data pins whose departure still
    /// changed (`TIM0507`) leave the endpoints behind them not timed.
    Stop(Vec<u32>),
}

/// Whether the paths of a [`Timer`] carry their points.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathPoints {
    Keep,
    Skip,
}

/// Whether the clock times of a timer (`Timer::ct`) are those of its current clock network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClockTimesState {
    /// Set by the clock pre-pass.
    Current,
    /// After an edit of a net of a propagated clock, or before the first pre-pass.
    OutOfDate,
}

/// A timer for one design and one set of constraints.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags of the state"
)]
pub struct Timer {
    pub(crate) src: Box<dyn TimingSource>,
    /// The scenarios, in declaration order.
    pub(crate) scenarios: Vec<craft_db::ScenarioDef>,
    /// The state of each scenario, scenario 0 at index 0 (`scenario`).
    pub(crate) sv: Vec<ScenarioState>,
    /// The scenario the code of one scenario works on: an index into `sv`, set by
    /// [`Timer::with_scenario`] and the loops over the scenarios, 0 otherwise. Nothing is
    /// moved: the states stay where they are.
    pub(crate) cur: usize,
    /// The notes of the values of every scenario in scenario order, as [`Timer::notes`] last
    /// made them.
    pub(crate) notes_merged: Vec<Diagnostic>,
    /// The notes of the last path query, as [`Timer::path_notes`] reads them.
    pub(crate) path_notes_merged: Vec<Diagnostic>,
    pub(crate) graph: Graph,
    pub(crate) res: Resolved,
    /// The lookups of the resolution of `res` and the objects they returned. Memory: see
    /// `cons::log`.
    pub(crate) qlog: crate::cons::QueryLog,
    /// The code and the message of every diagnostic the resolution of the constraints gave,
    /// in order: a resolution that an edit kept gives the same ones, which the check of the
    /// edit compares.
    pub(crate) res_notes: Vec<(String, String)>,
    /// The same for the walk of `set_case_analysis`.
    pub(crate) case_notes: Vec<(String, String)>,
    /// The seeds of the case analysis as `(vertex, value)`, sorted: what the resolution that
    /// built this timer read of `set_case_analysis`, to compare with a later one on the graph
    /// of the timer. Vertex IDs survive a topology patch, source pins do not (the pins of the
    /// top ports are numbered after the pins of the cells), and a renumbering follows them.
    pub(crate) case_pins: Vec<(VertexId, bool)>,
    /// Why the values are stale, while they are (`incr::why`); read by the next full run.
    pub(crate) stale_cause: crate::incr::why::FullCause,
    /// The cause the caller of the next full run names, taken by it.
    pub(crate) run_cause: Option<crate::incr::why::FullCause>,
    /// The same for the trace of the clock network .
    pub(crate) trace_notes: Vec<(String, String)>,
    /// The number of kept resolutions that a fresh resolution has compared with so far
    /// ([`Timer::check_kept_resolution`]).
    pub(crate) kept_checked: u64,
    /// The number of patched resolutions that a fresh build has been compared with so far
    /// ([`Timer::check_patched`]).
    pub(crate) patch_checked: u64,
    /// The number of clock refreshes that a fresh build has been compared with so far
    /// ([`Timer::check_patched`]).
    pub(crate) clock_checked: u64,
    /// A net of the network of a propagated clock was edited since the last
    /// [`Timer::settle_clock_times`]: some scenario that is not stale has clock times that are
    /// out of date.
    pub(crate) clock_dirty: bool,
    /// Tests: keep the resolution after a topology edit whatever the log says.
    #[cfg(test)]
    pub(crate) force_keep: bool,
    pub(crate) clk: ClockNet,
    /// Which clocks and pins are propagated (`timing.clocks` and `set_propagated_clock`).
    pub(crate) modes: crate::prop::clock::ClockModes,
    pub(crate) info: Vec<VInfo>,
    pub(crate) drives: Vec<u32>,
    pub(crate) in_delays: BTreeMap<VertexId, Range<usize>>,
    pub(crate) out_delays: BTreeMap<VertexId, Range<usize>>,
    pub(crate) rel: Relations,
    pub(crate) endpoints: Vec<Endpoint>,
    pub(crate) constrained: Vec<bool>,
    /// The vertices that reach a clock pin (`cons::clocks::reaches_clock_pin`), made at a
    /// build and kept as it is by a topology edit that keeps the clock network. One bit per
    /// vertex.
    pub(crate) clk_reach: crate::cons::clocks::BitSet,
    /// Whether only constant nets reach each vertex (`constants::tied_vertices`), kept by the
    /// local recomputation of a topology edit (`incr::edit`). One bit per vertex.
    pub(crate) tied: crate::cons::clocks::BitSet,
    /// Where the data of latches flows (`incr::latch_reach`), kept by a topology edit.
    pub(crate) reach: crate::incr::latch_reach::LatchReach,
    /// The ports on each net, for the classification of a sync (`incr::dirty::PortIndex`).
    pub(crate) port_nets: crate::incr::dirty::PortIndex,
    pub(crate) wire: Option<WireModel>,
    pub(crate) mode: DelayMode,
    /// Correlate mode: the drivers are read through their waveforms. A stage calculation in
    /// correlate mode does the same whatever the mode of the timer (`Timer::stage_calc_on` takes
    /// the mode of its caller).
    pub(crate) wave: bool,
    pub(crate) iters: u32,
    pub(crate) grain: usize,
    pub(crate) paths_per_endpoint: usize,
    /// The endpoint index of each vertex, or `NONE`.
    pub(crate) ep_of: Vec<u32>,
    /// What the incremental updates did.
    pub(crate) stats: IncrStats,
    /// The knobs the timer was made with, for a rebuild.
    pub(crate) knobs: TimingKnobs,
    /// The wire knobs the timer was made with, for a rebuild.
    pub(crate) wire_knobs: WireKnobs,
    /// The clock mode the timer times with, `timing.clocks` after `auto` is resolved.
    pub(crate) clock_mode: &'static str,
    /// The buffered-net model the timer was made with, for a rebuild; `None` with the model off.
    pub(crate) buffered: Option<Buffered>,
    /// The drive classes of the library for the model.
    pub(crate) classes: Option<DriveClasses>,
    /// The nets the model times, in one flat table; empty with the model off. Read through
    /// [`Timer::net_hop`] and `Env::net_hop` only.
    pub(crate) bufnets: BufTable,
    /// The fanout limit of a driver that has none from the constraints or the library.
    pub(crate) fanout_fallback: Option<f64>,
    /// What the design-rule limits are multiplied by (`Timer::set_limit_margin`).
    pub(crate) limit_margin: crate::drc::LimitMargin,
    /// The source keeps each instance of a block as one cell; a rebuild keeps it.
    pub(crate) cut_blocks: bool,
    /// The seeding the timer was made with, for a rebuild ([`crate::boundary`]).
    pub(crate) seeding: Option<crate::boundary::Seeding>,
    /// The seeds resolved on the graph.
    pub(crate) bseeds: crate::boundary::BoundarySeeds,
    /// What the wire model needs to build a net again.
    pub(crate) wire_ctx: Option<WireCtx>,
    /// The RC corner of the corner the timer times: the stored parasitics it reads.
    pub(crate) rc_corner: String,
    /// The stored parasitics of that RC corner in the snapshot the timer is of.
    pub(crate) stored: Option<std::sync::Arc<craft_db::Parasitics>>,
    /// The database (`Db::id`) and the epoch the state is of.
    pub(crate) bound: Option<(u64, Epoch)>,
    /// The estimator (`Estimator::id`) and its version the wire models are of; `None` before
    /// the first sync and after a failed one.
    pub(crate) para_at: Option<(u64, u64)>,
    /// The terminal bound of the estimator the timer last read ([`Estimator::bound`]): a net at
    /// it has the strip bound of its wire, and a stage of that many sinks takes the same wire.
    pub(crate) para_bound: Option<u32>,
    /// The placement (`PlacementView::id`) and its version the wire models are at; `None`
    /// before the first build at a placement and after a failed sync.
    pub(crate) place_at: Option<(u64, u64)>,
    /// Whether the running sync made the wire density map already: a sync whose steps each
    /// call for a new map makes it once. Set to false where a sync starts and by
    /// `locations_changed`, whose places change without a new version of the view.
    pub(crate) density_made: bool,
    /// The diagnostics of the last build.
    pub(crate) build_notes: Vec<Diagnostic>,
    /// How many of the last notes of `build_notes` are those of the latency annotations that
    /// were left out ([`crate::annot`]); they stay at the end, whatever the other notes do.
    pub(crate) annot_notes: usize,
    /// The numbers of entries left out, for a pin and for a clock, as the notes say.
    pub(crate) annot_gone: (usize, usize),
    /// The table the annotations were resolved from (`incr::annot_sync::table_arc`).
    pub(crate) annot_table: Option<std::sync::Arc<dyn craft_db::Extension>>,
    /// The notes of `build_notes` that the resolution made: the resolution's own, those of the
    /// trace of the clock network and the through-clock-pin notes ([`resolution_notes`]).
    pub(crate) notes_res: Range<usize>,
    /// The index in `build_notes` at which the `UNCONSTRAINED` note is, or would be, put: after
    /// the `TIED_ONLY` note ([`loose_note`]).
    pub(crate) notes_loose: usize,
    /// Whether `build_notes` holds the `UNCONSTRAINED` note, at `notes_loose`.
    pub(crate) loose_noted: bool,
    /// The error of the last sync, when it failed; the readers return it until a sync works.
    pub(crate) failed: Option<Diagnostic>,
    /// The forward frontier outside the stages [`Timer::bring_partial`] computes is left pending
    /// on purpose: arrivals and slews there are those of an earlier state, and the readiness of the
    /// forward pass (`forward_ready`, `drc_ready`) does not complete them. Set by
    /// `bring_partial`, cleared by `end_partial`.
    pub(crate) partial: bool,
    pub(crate) walked: std::sync::atomic::AtomicU64,
    /// Whether a path carries its points (`Timer::set_path_points`).
    pub(crate) path_points: PathPoints,
    /// The points made for paths, a work counter for tests.
    pub(crate) points_built: std::sync::atomic::AtomicU64,
    /// The latches, in the order of the source ID of the data pin.
    pub(crate) latches: Vec<Latch>,
    /// The index in `latches` of each endpoint, `NONE` for one that is no latch.
    pub(crate) latch_ix: Vec<u32>,
    /// The most rounds: the number of latches plus `timing.latch_iterations`.
    pub(crate) latch_cap: u32,
    /// The full updates run so far (a run of several scenarios counts once; the count of a
    /// scenario is `ScenarioState::runs`), so that an incremental update sees one run inside it.
    pub(crate) full_runs: u64,
    /// The moves evaluated since the last sync, with their answers (`incr::cone`).
    pub(crate) last_eval: BTreeMap<(usize, crate::incr::cone::Move), crate::incr::cone::Evaluated>,
    /// The buffers of the walk of a cone, kept between evaluations.
    pub(crate) cone_scratch: crate::incr::cone::ConeScratch,
    /// How the evaluated moves compared with their commits.
    pub(crate) cone_stats: crate::incr::cone::ConeStats,
}

pub(crate) fn invariant(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(INVARIANT, msg)
}

/// The estimated masters (abstract cell views) the design instantiates, with the number of
/// instances of each, sorted by name.
#[must_use]
pub fn estimated_instances(d: &craft_db::Design, libs: &LibSet) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        if let craft_db::MasterRef::LibCell(c) = *d.insts.master.get(i) {
            let m = libs.master(c);
            if m.estimated {
                match out.iter_mut().find(|e| e.0 == m.name) {
                    Some(e) => e.1 += 1,
                    None => out.push((m.name.clone(), 1)),
                }
            }
        }
    }
    out.sort();
    out
}

/// `TIM0707` when the design has instances of estimated masters.
fn estimated_note(d: &craft_db::Design, libs: &LibSet) -> Option<Diagnostic> {
    let est = estimated_instances(d, libs);
    let count: usize = est.iter().map(|e| e.1).sum();
    (count > 0).then(|| {
        Diagnostic::new(
            crate::codes::ESTIMATED_TIMING,
            format!(
                "timing through estimated macro views: {count} instances of {}; their timing is a model estimate",
                est.iter().map(|e| e.0.as_str()).collect::<Vec<_>>().join(", ")
            ),
        )
    })
}

/// The notes of `constants::propagate`: `TIM0111` with the counts when anything
/// changed, `TIM0112` and `TIM0113` for the seeds that need a word.
fn constant_notes(
    p: &crate::constants::Propagated,
    graph: &Graph,
    names: &dyn crate::source::Names,
) -> Vec<Diagnostic> {
    use crate::codes::{CASE_CONFLICT, CASE_UNCONNECTED, CONSTANTS_PROPAGATED};
    let mut out = Vec::new();
    if p.nets + p.sink_pins + p.cell_arcs + p.net_arcs > 0 {
        out.push(Diagnostic::new(
            CONSTANTS_PROPAGATED,
            format!(
                "constants disable {} cell arcs and {} net arcs: {} nets became constant \
                 through logic or case analysis and {} sink pins took a case analysis value",
                p.cell_arcs, p.net_arcs, p.nets, p.sink_pins
            ),
        ));
    }
    for (code, what, list) in [
        (
            CASE_CONFLICT,
            "on a pin that is held at the other value; the value of the command is used",
            &p.conflicts,
        ),
        (
            CASE_UNCONNECTED,
            "on a pin that has no net; nothing is applied",
            &p.unconnected,
        ),
    ] {
        if list.is_empty() {
            continue;
        }
        let first: Vec<String> = list
            .iter()
            .take(3)
            .map(|&v| format!("`{}`", names.pin(graph.vertex_src[v as usize])))
            .collect();
        out.push(Diagnostic::new(
            code,
            format!(
                "{} `set_case_analysis` values {what}; first: {}",
                list.len(),
                first.join(", ")
            ),
        ));
    }
    out
}

/// Where a timer takes its wire models from when it is built: the estimator, at the
/// positions of a placement.
pub(crate) struct Wires<'a> {
    pub(crate) placement: &'a dyn PlacementView,
    pub(crate) para: &'a mut Estimator,
    /// The design, for the stored parasitics; `None` for a source that is not a database.
    pub(crate) design: Option<&'a craft_db::Design>,
}

/// The configuration a timer was made with. Every rebuild (a sync that builds again, a
/// renumbering, the fresh timer of `timing.check_full`) makes the new timer from it.
#[derive(Clone, Debug)]
pub(crate) struct Config {
    pub(crate) knobs: TimingKnobs,
    pub(crate) wire: WireKnobs,
    /// The buffered-net model, or `None`. Not in `WireCtx`: with `timing.wire = none` there is
    /// no wire context.
    pub(crate) buffered: Option<Buffered>,
    pub(crate) fanout_fallback: Option<f64>,
    /// Wire models on the nets of the propagated clock network only
    /// (`skew::ClockNetworkTimer`).
    pub(crate) clock_only: bool,
    pub(crate) limit_margin: crate::drc::LimitMargin,
    /// A library packed once for many timers, used for the library of corner 0 when the delay
    /// mode is not gain and the set of the design equals the packed one.
    pub(crate) packed: Option<std::sync::Arc<SharedPack>>,
    /// Each instance of a block is one cell without arcs ([`NetlistSource::new_cut_blocks`]).
    pub(crate) cut_blocks: bool,
    /// The times of the other side of a block boundary, or `None` ([`crate::boundary`]).
    pub(crate) seeding: Option<crate::boundary::Seeding>,
    /// The wire density map of the timer this one replaces: a build again takes it, so every
    /// build of one timer has the same wires ([`crate::para::density`]). `None` for a first build.
    pub(crate) density: Option<std::sync::Arc<crate::para::WireDensity>>,
}

/// The packed library of a library set, made once and given to many timers of designs on that
/// set ([`Timer::new_packed`]): the timer then skips the packing, which is the same call
/// ([`PackedLib::build_with_job`]) with the same result. Read-only, so it is shared across threads.
#[derive(Debug)]
pub struct SharedPack {
    /// The set that was packed: a timer uses the pack only for a design on an equal set.
    libs: LibSet,
    lib: std::sync::Arc<PackedLib>,
    notes: Vec<Diagnostic>,
}

impl SharedPack {
    /// Packs `libs`.
    ///
    /// # Errors
    /// The errors of [`PackedLib::build_with_job`].
    pub fn new(libs: &LibSet, job: &Job) -> Result<SharedPack, Diagnostic> {
        let (lib, notes) = PackedLib::build_with_job(libs, job)?;
        Ok(SharedPack {
            libs: libs.clone(),
            lib: std::sync::Arc::new(lib),
            notes,
        })
    }
}

/// Whether every library cell of `d` has a place at `placement` (and there is one): the
/// placed design that `timing.wire = auto` times with wires.
fn all_placed(d: &craft_db::Design, placement: &dyn PlacementView) -> bool {
    let mut any = false;
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i)
            || !matches!(*d.insts.master.get(i), craft_db::MasterRef::LibCell(_))
        {
            continue;
        }
        if placement
            .inst_place(craft_core::id::InstId::new(i))
            .is_none()
        {
            return false;
        }
        any = true;
    }
    any
}

/// `TIM0411` when `placement` is of another generation of the design than `d`.
pub(crate) fn same_generation(
    placement: &dyn PlacementView,
    d: &craft_db::Design,
) -> Result<(), Diagnostic> {
    if placement.generation() == d.generation {
        return Ok(());
    }
    Err(Diagnostic::new(
        crate::codes::OVERLAY_STALE,
        format!(
            "the placement was made for generation {}; the design is at generation {}",
            placement.generation(),
            d.generation
        ),
    ))
}

/// The scenarios a timer is built for.
#[derive(Clone, Copy)]
pub(crate) enum ModeSel<'a> {
    /// The scenarios of the design, which must be in one mode.
    Design,
    /// One scenario in the first corner, with the constraints of the mode.
    Corner0(&'a str),
    /// The scenarios of the design that are in the mode.
    Scenarios(&'a str),
}

/// The code and the message of each diagnostic, in order: what a check compares.
pub(crate) fn notes_of(ds: &[Diagnostic]) -> Vec<(String, String)> {
    ds.iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

impl Timer {
    /// The load of net `n` in scenario `sn` less what this timer was seeded with at sinks of the
    /// net: the other side's own, which does not go back to it (a net that loops back through
    /// blocks settles).
    pub(crate) fn load_without_seeds(&self, sn: usize, n: usize) -> NetLoad {
        let mut l = self.sv[sn].loads[n];
        let first = self.bseeds.loads.partition_point(|s| s.0 < n);
        for (_, s) in self.bseeds.loads[first..].iter().take_while(|s| s.0 == n) {
            for rf in Rf::ALL {
                l.pin[rf.idx()] -= s.pin[rf.idx()];
            }
            for el in El::ALL {
                l.port[el.idx()] -= s.port[el.idx()];
            }
        }
        l
    }
}

impl Timer {
    /// The wire model the timer times with, `timing.wire` after `auto` is resolved: `steiner`
    /// or `none`.
    #[must_use]
    pub fn wire_name(&self) -> &'static str {
        crate::knobs::wire_for(self.wire.is_some())
    }

    /// The clock mode the timer times with, `timing.clocks` after `auto` is resolved: `sdc`,
    /// `propagated` or `ideal`.
    #[must_use]
    pub fn clocks_name(&self) -> &'static str {
        self.clock_mode
    }

    /// A timer for the design of `snap` and its stored constraints.
    ///
    /// # Errors
    /// `TIM0108` when the design has no library set; otherwise the errors of
    /// [`Timer::with_source`] and of [`NetlistSource::new`].
    pub fn new(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::new_buffered(snap, knobs, wire, None, job)
    }

    /// As [`Timer::new`], with the buffered-net model `buffered` (`new` has none). The wire
    /// model is on the committed placement of `snap`, from an estimator of its own that the
    /// timer does not keep: a timer for one query. A timer that follows edits is made with
    /// [`Timer::new_placed`] or [`Timer::from_db`].
    ///
    /// # Errors
    /// As [`Timer::new`].
    pub fn new_buffered(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        buffered: Option<&Buffered>,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::new_placed(
            snap,
            &DesignPlacement::new(snap),
            &mut Estimator::new(),
            knobs,
            wire,
            buffered,
            job,
        )
    }

    /// As [`Timer::new`] with each instance of a block (`design.block`) kept as one cell with
    /// no arcs ([`NetlistSource::new_cut_blocks`]): the top is timed without the contents of
    /// its blocks, a block used more than once is not `DB0225`, and the output pins of a block
    /// instance are untimed start points. A rebuild of the timer keeps the mode.
    ///
    /// # Errors
    /// As [`Timer::new`].
    pub fn new_cut_blocks(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::new_scoped_packed(
            snap,
            &DesignPlacement::new(snap),
            &mut Estimator::new(),
            (knobs, wire, None),
            (false, ModeSel::Design),
            (None, true, None),
            job,
        )
    }

    /// As [`Timer::new`] with the times of the other side of a block boundary
    /// ([`crate::boundary`]): `cut_blocks` keeps each instance of a block as a cell
    /// ([`Timer::new_cut_blocks`]) and `seeding` says what starts and ends at the cut pins, or at
    /// the ports of a timer rooted at a block. A sync of the timer is a rebuild.
    ///
    /// # Errors
    /// As [`Timer::new`]; `TIM0829` for a propagated clock, `TIM0830` when the clock tables
    /// differ, `TIM0832` with a buffered-net model, with a wire model and a timer rooted at a
    /// block, or with a wire model and a cut pin that `placement` gives no location
    /// (`PlacementView::block_pin`); the placement is the overlay of a trial or the committed one.
    pub fn new_seeded(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        placement: &dyn PlacementView,
        (cut_blocks, seeding): (bool, crate::boundary::Seeding),
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::new_scoped_packed(
            snap,
            placement,
            &mut Estimator::new(),
            (knobs, wire, None),
            (false, ModeSel::Design),
            (None, cut_blocks, Some(seeding)),
            job,
        )
    }

    /// As [`Timer::new_buffered`] (without a buffered-net model) with the library packed once
    /// in `packed`: the values of the timer are equal to those of [`Timer::new_buffered`]. It
    /// is for many small timers over one library set. A timer in gain mode, in a corner other
    /// than the first, or on a library set other than the packed one packs for itself.
    ///
    /// # Errors
    /// As [`Timer::new`].
    pub fn new_packed(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        packed: &std::sync::Arc<SharedPack>,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::new_scoped_packed(
            snap,
            &DesignPlacement::new(snap),
            &mut Estimator::new(),
            (knobs, wire, None),
            (false, ModeSel::Design),
            (Some(packed), false, None),
            job,
        )
    }

    /// As [`Timer::new_buffered`], with the pin locations of `placement` (the committed
    /// placement, or a trial placement that the design does not hold, which needs no `placed`
    /// fact) and the wire models from `para`. The timer keeps neither: a later [`Timer::sync`]
    /// is given both again.
    ///
    /// # Errors
    /// As [`Timer::new`]; `TIM0411` for a placement of another generation of the design.
    pub fn new_placed(
        snap: &Snapshot,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        buffered: Option<&Buffered>,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::new_scoped(
            snap,
            placement,
            para,
            (knobs, wire, buffered),
            (false, ModeSel::Design),
            job,
        )
    }

    /// As [`Timer::new`] for the scenarios of the mode `mode` (every corner the design declares
    /// for it), for a design whose scenarios are in several modes. The wire model is on the
    /// committed placement, as in [`Timer::new_buffered`].
    ///
    /// # Errors
    /// As [`Timer::new`]; `TIM0820` when the design has no scenario in `mode`.
    pub fn new_in_mode(
        snap: &Snapshot,
        mode: &str,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::new_scoped(
            snap,
            &DesignPlacement::new(snap),
            &mut Estimator::new(),
            (knobs, wire, None),
            (false, ModeSel::Scenarios(mode)),
            job,
        )
    }

    /// [`Timer::new_placed`], with wire models on the nets of the propagated clock network only
    /// when `clock_only`.
    pub(crate) fn new_scoped(
        snap: &Snapshot,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        knobs: (&TimingKnobs, &WireKnobs, Option<&Buffered>),
        scope: (bool, ModeSel<'_>),
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::new_scoped_packed(
            snap,
            placement,
            para,
            knobs,
            scope,
            (None, false, None),
            job,
        )
    }

    /// [`Timer::new_scoped`] with a library packed beforehand and, when `cut_blocks`, each
    /// instance of a block kept as one cell ([`NetlistSource::new_cut_blocks`]).
    pub(crate) fn new_scoped_packed(
        snap: &Snapshot,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        knobs: (&TimingKnobs, &WireKnobs, Option<&Buffered>),
        scope: (bool, ModeSel<'_>),
        parts: (
            Option<&std::sync::Arc<SharedPack>>,
            bool,
            Option<crate::boundary::Seeding>,
        ),
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        // The builds of seeded timers are counted ([`crate::incr::seeded_rebuilds`]).
        if parts.2.is_some() {
            crate::incr::note_seeded_build();
        }
        Timer::new_scoped_packed_inner(snap, placement, para, knobs, scope, parts, job)
    }

    fn new_scoped_packed_inner(
        snap: &Snapshot,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        (knobs, wire, buffered): (&TimingKnobs, &WireKnobs, Option<&Buffered>),
        (clock_only, mode): (bool, ModeSel<'_>),
        (packed, cut_blocks, seeding): (
            Option<&std::sync::Arc<SharedPack>>,
            bool,
            Option<crate::boundary::Seeding>,
        ),
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        crate::build::checkpoint(Some(job), "timer.entry")?;
        same_generation(placement, &snap.design)?;
        if knobs.wire == "table" {
            crate::table_source::attach(
                snap,
                para,
                knobs,
                all_placed(&snap.design, placement),
                job,
            )?;
        }
        let src = NetlistSource::new_checked(snap, Some(job), cut_blocks)?;
        let no_load = src.block_input_pins();
        let libs = snap
            .design
            .libs
            .clone()
            .ok_or_else(|| Diagnostic::new(NO_LIBRARY, "the design has no library set"))?;
        let (views, cons) = match mode {
            ModeSel::Corner0(m) => Views::of_mode(&snap.design, m)?,
            ModeSel::Scenarios(m) => Views::of_design_in(&snap.design, Some(m))?,
            ModeSel::Design => Views::of_design(&snap.design)?,
        };
        let seeded_in = matches!(seeding, Some(crate::boundary::Seeding::Blocks(_)));
        let (t, mut notes) = Timer::build(
            Box::new(src.in_mode(&views.scenarios[0].mode)),
            Wires {
                placement,
                para,
                design: Some(&snap.design),
            },
            &libs,
            &cons,
            &views,
            &Config {
                knobs: knobs.clone(),
                wire: wire.clone(),
                buffered: buffered.cloned(),
                fanout_fallback: None,
                clock_only,
                limit_margin: crate::drc::LimitMargin::NONE,
                packed: packed.cloned(),
                cut_blocks,
                seeding,
                density: None,
            },
            job,
        )?;
        notes.extend(estimated_note(&snap.design, &libs));
        if no_load > 0 && !seeded_in {
            notes.push(Diagnostic::new(
                crate::codes::BLOCK_PORT_NO_LOAD,
                format!("{no_load} block input pins add no load to their nets"),
            ));
        }
        Ok((t, notes))
    }

    /// The estimator (`Estimator::id`) and its version the wire models of the timer are of,
    /// `None` before the first build from an estimator and after a failed sync.
    #[must_use]
    #[doc(hidden)]
    pub fn para_cursor(&self) -> Option<(u64, u64)> {
        self.para_at
    }

    /// The configuration the timer was made with, for a rebuild.
    pub(crate) fn config(&self) -> Config {
        Config {
            knobs: self.knobs.clone(),
            wire: self.wire_knobs.clone(),
            buffered: self.buffered.clone(),
            fanout_fallback: self.fanout_fallback,
            // A rebuild comes from an update, and only a timer with a data path has one.
            clock_only: false,
            limit_margin: self.limit_margin,
            packed: None,
            cut_blocks: self.cut_blocks,
            seeding: self.seeding.clone(),
            density: self
                .wire_ctx
                .as_ref()
                .and_then(|c| c.density.as_ref())
                .map(|d| d.map.clone()),
        }
    }

    /// A timer for any source of timing graphs.
    ///
    /// The diagnostics are the notes and warnings of the build: arc kinds not timed, loops
    /// broken, constraint notes, clock network findings, `TIM0275`, `TIM0501` and `TIM0509`.
    ///
    /// # Errors
    /// The first error of constraint resolution; `TIM0270` and `TIM0271` for a generated clock
    /// without one master that reaches its source; `TIM0277` and `TIM0278` for a clock that
    /// cannot be used; `TIM0308` for gain mode without a reference buffer; `TIM0109` for a
    /// cell arc given as a line in gain; `TIM0404` and `TIM0401` for
    /// `timing.wire = steiner` on a design that is not placed; the errors of the graph build
    /// and of the source.
    #[allow(
        clippy::too_many_arguments,
        reason = "the source, its positions and estimator, the design and the knobs"
    )]
    pub fn with_source(
        src: Box<dyn TimingSource>,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        libs: &LibSet,
        cons: &craft_db::constraints::Constraints,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        buffered: Option<&Buffered>,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::build(
            src,
            Wires {
                placement,
                para,
                design: None,
            },
            libs,
            cons,
            &Views::single(libs),
            &Config {
                knobs: knobs.clone(),
                wire: wire.clone(),
                buffered: buffered.cloned(),
                fanout_fallback: None,
                clock_only: false,
                limit_margin: crate::drc::LimitMargin::NONE,
                packed: None,
                cut_blocks: false,
                seeding: None,
                density: None,
            },
            job,
        )
    }

    /// The one constructor of a timer: every build and rebuild comes here with the whole
    /// configuration, so a rebuild times the design the timer timed.
    ///
    /// # Errors
    /// As [`Timer::with_source`].
    #[allow(clippy::too_many_lines, reason = "one step per table the passes read")]
    pub(crate) fn build(
        src: Box<dyn TimingSource>,
        wires: Wires<'_>,
        libs: &LibSet,
        cons: &craft_db::constraints::Constraints,
        views: &Views,
        cfg: &Config,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        let resolved;
        let knobs = if cfg.knobs.wire == "auto"
            || cfg.knobs.wire == "table"
            || cfg.knobs.clocks == "auto"
        {
            let mut k = cfg.knobs.clone();
            // `table` is the Steiner model with the table on the estimator (`table_source`).
            if k.wire == "table" {
                "steiner".clone_into(&mut k.wire);
            }
            if k.wire == "auto" {
                let placed = wires.design.is_some_and(|d| all_placed(d, wires.placement));
                crate::knobs::wire_for(placed).clone_into(&mut k.wire);
            }
            if k.clocks == "auto" {
                let tree = wires
                    .design
                    .is_some_and(|d| sc_ctree::ClockTreeRecord::of(d).is_some());
                crate::knobs::clocks_for(tree).clone_into(&mut k.clocks);
            }
            resolved = k;
            &resolved
        } else {
            &cfg.knobs
        };
        let wire = &cfg.wire;
        if cfg.seeding.is_some() && cfg.buffered.is_some() {
            return Err(Diagnostic::new(
                crate::codes::BOUNDARY_LUMPED,
                "boundary seeds are given to a timer with a buffered-net model",
            ));
        }
        if matches!(cfg.seeding, Some(crate::boundary::Seeding::Ports(_)))
            && knobs.wire == "steiner"
        {
            return Err(Diagnostic::new(
                crate::codes::BOUNDARY_LUMPED,
                "boundary seeds are given to a timer rooted at a block with a wire model",
            ));
        }
        let mode = DelayMode::from_knob(&knobs.delay_calc)
            .ok_or_else(|| invariant(format!("unknown delay mode `{}`", knobs.delay_calc)))?;
        // The library of the corner of scenario 0 is the one the graph is built from; the
        // other corners are packed in its numbering of cells, pins and arcs.
        let corner0 = views.corner_of(&views.scenarios[0])?;
        let used: Vec<usize> = {
            let mut u: Vec<usize> = views
                .scenarios
                .iter()
                .map(|s| views.corner_of(s))
                .collect::<Result<_, _>>()?;
            u.sort_unstable();
            u.dedup();
            u
        };
        if used.iter().any(|&c| c != 0) {
            // The stored parasitics of an RC corner a scenario times: the timer reads the RC
            // corner of the first scenario only.
            let stored_used = wires.design.is_some_and(|d| {
                used.iter().any(|&c| {
                    d.parasitics
                        .iter()
                        .any(|p| p.rc_corner == views.corners[c].rc)
                })
            });
            let option = if knobs.wire == "steiner" {
                Some(if cfg.knobs.wire == "auto" {
                    "timing.wire = auto (steiner on a placed design)"
                } else {
                    "timing.wire = steiner"
                })
            } else if stored_used {
                Some("the stored parasitics")
            } else if cfg.buffered.is_some() {
                Some("the buffered-net model")
            } else if mode == DelayMode::Gain {
                Some("the gain delay calculation")
            } else {
                None
            };
            if let Some(option) = option {
                return Err(Diagnostic::new(
                    crate::codes::CORNER_OPTION,
                    format!(
                        "{option} does not work with a scenario in a corner other than the first yet"
                    ),
                ));
            }
        }
        let live = job.live();
        let phase = live.phase("pack");
        let (lib, mut diags) = if let Some(p) = cfg
            .packed
            .as_ref()
            .filter(|p| corner0 == 0 && mode != DelayMode::Gain && p.libs == *libs)
        {
            // The library packed once for many timers: the same packing, not repeated.
            let mut diags = p.notes.clone();
            if mode == DelayMode::Correlate {
                diags.extend(p.lib.wave_notes());
            }
            (p.lib.clone(), diags)
        } else {
            let (mut lib, mut diags) = if corner0 == 0 {
                PackedLib::build_with_job(libs, job)?
            } else {
                PackedLib::build_corner(libs, &views.corners[corner0], job)?
            };
            if mode == DelayMode::Gain {
                diags.extend(lib.fit_fallback_note());
            }
            // Correlate mode reads the waves of the arcs: one note for each reason an arc has
            // none (`TIM0425` to `TIM0428`).
            if mode == DelayMode::Correlate {
                diags.extend(lib.wave_notes());
            }
            if mode == DelayMode::Gain {
                let (buffer, note) = reference_buffer(libs, "")?;
                diags.extend(note);
                lib.set_family_caps(libs);
                lib.gain = Some(gain_model(libs, &lib, knobs.gain_target, buffer));
            }
            (std::sync::Arc::new(lib), diags)
        };
        drop(phase);
        let phase = live.phase("graph");
        let mut input = src.input(&lib, job)?;
        if let (Some(crate::boundary::Seeding::Blocks(b)), Some(nl)) =
            (&cfg.seeding, src.as_netlist())
        {
            crate::boundary::inject_through(&mut input, nl, &b.through);
        }
        let (mut graph, gd) = Graph::build_with(
            &input,
            &lib,
            job,
            src.names(),
            knobs.level_spare,
            knobs.preset_clear_arcs,
            knobs.bidirect_inst_paths,
        )?;
        diags.extend(gd);
        let lines = graph
            .models
            .iter()
            .filter(|m| matches!(m, ArcModel::Line { .. }))
            .count();
        if lines > 0 {
            return Err(Diagnostic::new(
                ARC_MODEL_BAD,
                format!("{lines} cell arcs are lines in gain, which have no input capacitance"),
            ));
        }
        // What each vertex is, then the input is not needed any more. The pins of the input
        // are in ascending order of ID, so each vertex finds its record by bisection: no table
        // of the pins is made.
        let nv = graph.vertices();
        let info: Vec<VInfo> = craft_kernel::map_range(nv, |v| {
            let src_pin = graph.vertex_src[v];
            let Ok(i) = input.pins.binary_search_by_key(&src_pin.0, |p| p.id.0) else {
                // A spare slot.
                return SPARE_INFO;
            };
            let rec = &input.pins[i];
            let cell = rec.cell.and_then(|c| match input.cells[c as usize].model {
                CellModel::Lib(id) => Some(id),
                CellModel::Arcs(_) => None,
            });
            VInfo {
                kind: rec.kind,
                cell,
                pin: rec.lib_pin.unwrap_or(0),
            }
        });
        let kinds: Vec<PinKind> = craft_kernel::map_range(nv, |v| info[v].kind);
        // A cell that a corner of a scenario lacks cannot be timed there.
        for &c in used.iter().filter(|&&c| c != 0) {
            let corner = &views.corners[c];
            let lacking = craft_kernel::compact(nv, |v| {
                info[v].cell.is_some_and(|id| {
                    corner
                        .map
                        .get(id.raw() as usize)
                        .is_none_or(Option::is_none)
                })
            });
            if let Some(&v) = lacking.first() {
                let pin = src.names().pin(graph.vertex_src[v as usize]);
                let inst = craft_core::hier_name::split_pin(&pin).map_or(pin.as_str(), |(i, _)| i);
                let cell = info[v as usize]
                    .cell
                    .map_or_else(String::new, |id| libs.master(id).name.clone());
                return Err(Diagnostic::new(
                    crate::codes::CELL_NOT_IN_CORNER,
                    format!(
                        "instance {inst} is of the cell {cell}, which the corner {} lacks \
                         ({} instances are of such cells)",
                        corner.name,
                        lacking.len()
                    ),
                ));
            }
        }
        drop(phase);
        // Constants: case analysis, then the values through the logic. Before the resolution,
        // which reads the disabled arcs.
        let phase = live.phase("constants");
        let case =
            crate::cons::case_analysis(cons, src.objects(), &graph, &lib, Some(libs), Some(&input));
        let (seeds, sd) = match case {
            Ok(ok) => ok,
            Err(case_diags) => {
                // The values of the case analysis are not applied; the resolution still runs,
                // so that one pass reports every problem of the constraints.
                let clk_cx = ClockCx {
                    names: src.names(),
                    kinds: &kinds,
                    topo: Some(&input),
                };
                let rest = match crate::cons::resolve_logged(
                    cons,
                    src.objects(),
                    &graph,
                    &lib,
                    Some(libs),
                    clk_cx,
                ) {
                    Ok((_, d, _)) | Err(d) => d,
                };
                return Err(problems_error(
                    cons,
                    case_diags.into_iter().chain(rest).collect(),
                ));
            }
        };
        let case_notes = notes_of(&sd);
        let mut case_pins: Vec<(VertexId, bool)> = seeds.clone();
        case_pins.sort_unstable();
        diags.extend(sd);
        diags.extend(constant_notes(
            &crate::constants::propagate(&mut graph, &lib, &info, &seeds),
            &graph,
            src.names(),
        ));
        drop(phase);
        let clk_cx = ClockCx {
            names: src.names(),
            kinds: &kinds,
            topo: Some(&input),
        };
        let phase = live.phase("resolve");
        let (mut res, rd, qlog, _) = crate::cons::resolve_logged_in(
            cons,
            src.objects(),
            &graph,
            &lib,
            Some(libs),
            clk_cx,
            &live,
        )
        .map_err(|ds| problems_error(cons, ds))?;
        drop(phase);
        drop(input);

        // The clock network, which also makes the waveforms of the generated clocks. Serial: one
        // clock at a time in clock order, a generated clock needs its master; the work is the
        // clock network.
        let phase = live.phase("clocks");
        let (mut clk, cd) = trace(&graph, &lib, &mut res, src.names(), &kinds);
        if cd
            .iter()
            .any(|d| d.severity() == craft_api::diag::Severity::Error)
        {
            return Err(first_error(&cd));
        }
        let res_notes = notes_of(&rd);
        let trace_notes = notes_of(&cd);
        let notes_start = diags.len();
        diags.extend(resolution_notes(rd, cd, &res, &clk));
        let notes_res = notes_start..diags.len();
        if let Some(d) = check_waveforms(&res).into_iter().next() {
            return Err(d);
        }
        let (rel, rn) = Relations::build(&res);
        if rn
            .iter()
            .any(|d| d.severity() == craft_api::diag::Severity::Error)
        {
            return Err(first_error(&rn));
        }
        diags.extend(rn);
        // Which clocks are propagated; their members get wire models.
        let clock_modes = crate::prop::clock::ClockModes::new(&res, &knobs.clocks);
        clk.propagated = clock_modes.members(&clk, &res, nv);
        clk.timed = clock_modes.timed(&clk, &clk.propagated);
        diags.extend(crate::prop::clock::mode_notes(
            &res,
            &clk,
            &clock_modes,
            &kinds,
            src.names(),
            &graph,
        ));

        let bseeds = match &cfg.seeding {
            Some(s) => crate::boundary::resolve(s, &*src, (&graph, &info, &res), &clock_modes)?,
            None => crate::boundary::BoundarySeeds::default(),
        };
        if cfg.seeding.is_some() && knobs.wire == "steiner" {
            // A wire model reads the load of the other side as the capacitance of the cut pin
            // it is placed at, so every cut pin needs a location.
            if let Some(pin) =
                crate::boundary::unlocated_cut_pin(&*src, &graph, &Placed::of(wires.placement))
            {
                return Err(Diagnostic::new(
                    crate::codes::BOUNDARY_LUMPED,
                    format!(
                        "boundary seeds are given to a timer with a wire model, and the cut pin `{pin}` has no location"
                    ),
                ));
            }
            res.seed_cap.clone_from(&bseeds.caps);
        }
        drop(phase);
        // Loads and drivers of the nets.
        let phase = live.phase("tables");
        let nn = graph.nets.driver.len();
        // A source may give a pin as the driver of two nets: the last net holds it, whatever
        // the order of the writes (the minimum of the mirrored net numbers).
        let last_net = craft_kernel::min_into(nv, NONE, nn, |n| {
            let d = graph.nets.driver[n];
            (d != NONE).then(|| (d, (NONE - 1).saturating_sub(u32::try_from(n).unwrap_or(0))))
        });
        let drives = craft_kernel::map_range(nv, |v| match last_net[v] {
            NONE => NONE,
            m => NONE - 1 - m,
        });
        // Per net in parallel; the sums inside a net run in sink order.
        let mut loads: Vec<NetLoad> =
            craft_kernel::map_range(nn, |n| net_load(&graph, &lib, &res, &info, n));
        add_seed_loads(&mut loads, &bseeds);

        // The I/O delays of each port.
        let (in_delays, out_delays) = io_delay_ranges(&res);

        // Endpoints, in vertex order.
        let mut endpoints = endpoints_of(&graph, &lib, &clk, &info);
        add_seeded_endpoints(&mut endpoints, &bseeds);
        // Endpoints that only constant nets reach are not timed (`TIM0275`), and the others
        // without a capture clock neither (`TIM0501`).
        let tied = crate::constants::tied_vertices(&graph, &clk);
        // The endpoints of a note are found in parallel; only the listed ones get a name.
        let listed =
            |eps: &[u32]| -> Vec<String> { listed_endpoints(src.names(), &graph, &endpoints, eps) };
        let tied_eps =
            craft_kernel::compact(endpoints.len(), |i| tied[endpoints[i].vertex.0 as usize]);
        if !tied_eps.is_empty() {
            diags.push(Diagnostic::new(
                TIED_ONLY,
                format!(
                    "{} endpoints are reached only from constant nets and are not timed; \
                     first: {}",
                    tied_eps.len(),
                    first_names(&listed(&tied_eps))
                ),
            ));
        }
        let constrained = constrained_of(&graph, &clk, &out_delays, &res, &endpoints, &tied);
        let clk_reach = crate::cons::clocks::reaches_clock_pin(&graph, &lib);
        let tied_bits = crate::cons::clocks::BitSet::from_fn(nv, |v| tied[v]);
        let port_nets = src
            .as_netlist()
            .map(|nl| crate::incr::dirty::PortIndex::new(nl.design()))
            .unwrap_or_default();
        let loose = craft_kernel::compact(endpoints.len(), |i| {
            !constrained[i] && !tied[endpoints[i].vertex.0 as usize]
        });
        let notes_loose = diags.len();
        let loose_noted = !loose.is_empty();
        if loose_noted {
            diags.push(loose_note(loose.len(), &listed(&loose).join(", ")));
        }

        diags.extend(checks_not_done(&lib, &info, &graph, src.names()));

        let latches = latches(&graph, &endpoints);
        let n_latches = latches.len();
        let ep_of = craft_kernel::scatter(nv, NONE, endpoints.len(), |i| {
            Some((endpoints[i].vertex.0, u32::try_from(i).unwrap_or(NONE)))
        });
        let latch_ix = crate::incr::latch_fast::index(endpoints.len(), &latches);
        let reach = crate::incr::latch_reach::LatchReach::build(
            &crate::incr::latch_reach::Probe {
                g: &graph,
                ep_of: &ep_of,
                endpoints: &endpoints,
            },
            &latches,
        );

        // The drive classes of the library and the table of the buffered-net model.
        let classes = match &cfg.buffered {
            Some(b) => Some(DriveClasses::build(
                &*b.model,
                &crate::stage::StageCalc::lumped(&lib, mode),
                &lib,
            )?),
            None => None,
        };
        let mut bufnets = match &cfg.buffered {
            Some(_) => BufTable::on(nn),
            None => BufTable::default(),
        };
        drop(phase);
        // The wire model.
        let phase = live.phase("wires");
        let mut wire_ctx = None;
        let mut para_at = None;
        let mut para_bound = None;
        // The placement the timer is at, whatever the wire knob.
        let Wires {
            placement,
            para,
            design,
        } = wires;
        // The stored parasitics of the RC corner of the corner the timer times.
        let rc_corner = views.corners[corner0].rc.clone();
        let stored: Option<std::sync::Arc<craft_db::Parasitics>> = design.and_then(|d| {
            d.parasitics
                .iter()
                .find(|p| p.rc_corner == rc_corner)
                .cloned()
        });
        let place_at = Some((placement.id(), placement.version()));
        let wire_model = if knobs.wire == "steiner" {
            require_placed(any_placed(&graph, &*src, &Placed::of(placement)))?;
            let lut = Lut::load()?;
            let mut ctx = crate::para::wire_ctx(libs, knobs, wire)?;
            ctx.table = para.table();
            if let Some(table) = &ctx.table {
                // The layers of a route are more than those of the trees, so its note stands for both.
                let said = table.notes();
                ctx.notes
                    .retain(|n| !said.iter().any(|m| m.code() == n.code()));
                ctx.notes.extend_from_slice(said);
            }
            // A timer of the clock network alone has no signal wire, so no note of a slope.
            diags.extend(
                ctx.notes
                    .iter()
                    .filter(|n| {
                        !(cfg.clock_only
                            && n.code().as_str() == crate::codes::WIRE_NO_SLOPE.as_str())
                    })
                    .cloned(),
            );
            // The density term: the map of this placement, or the one of the timer this one
            // replaces. Not built without a slope, and not for a timer of the clock network.
            if let Some(slope) = crate::para::density_slope(wire)?.filter(|&v| v > 0.0)
                && !cfg.clock_only
            {
                let map = if let Some(m) = &cfg.density {
                    m.clone()
                } else {
                    let tile = crate::para::density_tile(wire)?;
                    crate::prop::wire::density_map(
                        &crate::prop::wire::SpecIn {
                            graph: &graph,
                            lib: &lib,
                            clk: &clk,
                            info: &info,
                            res: &res,
                            src: &*src,
                            at: Placed::of(placement),
                            names: src.names(),
                            stored: stored.as_deref(),
                        },
                        tile,
                        ctx.dbu_per_um,
                    )?
                };
                ctx.density = Some(crate::para::DensityTerm { slope, map });
            }
            let w = WireIn {
                graph: &graph,
                lib: &lib,
                clk: &clk,
                info: &info,
                res: &res,
                src: &*src,
                at: Placed::of(placement),
                names: src.names(),
                ctx: &ctx,
                lut,
                buffered: cfg.buffered.as_ref().zip(classes.as_ref()),
                stored: stored.as_deref(),
            };
            let nets: Vec<u32> = if cfg.clock_only {
                crate::prop::clock::network_nets(&graph, &clk)?
            } else {
                (0..u32::try_from(nn).unwrap_or(NONE)).collect()
            };
            let (built, pieces) = crate::prop::wire::request(&w, para, &nets, &bufnets)?;
            if cfg.buffered.is_some() {
                bufnets.install(nn, &pieces);
            }
            para_at = Some((para.id(), para.version()));
            para_bound = para.bound();
            if stored.is_some() {
                diags.push(parasitics_note(&rc_summary(&graph, &clk, &nets, &built)));
            }
            if let Some(note) = &ctx.clock_note
                && clock_net_estimated(&w, &nets, &built)
            {
                diags.push(note.clone());
            }
            let mut model = WireModel {
                nets: vec![None; nn],
                ..WireModel::default()
            };
            model.set(&nets, built);
            wire_ctx = Some(ctx);
            Some(model)
        } else if let Some(p) = stored.as_deref() {
            // The stored networks are read whatever the wire knob: a net with a network is
            // timed with it, every other net keeps the estimate of the knob, which is no wire.
            let all: Vec<u32> = (0..u32::try_from(nn).unwrap_or(NONE)).collect();
            let c = SpecIn {
                graph: &graph,
                lib: &lib,
                clk: &clk,
                info: &info,
                res: &res,
                src: &*src,
                at: Placed::of(placement),
                names: src.names(),
                stored: Some(p),
            };
            let (built, unusable) = crate::prop::wire::stored_models(&c, &all);
            let mut sum = crate::para::estimator::RcSummary::default();
            for (nw, _) in built.iter().flatten() {
                sum.add(nw.rc);
            }
            sum.unusable = unusable.len() as u64;
            let with_wire = all
                .iter()
                .filter(|&&n| crate::prop::wire::wired(&graph, &clk, n))
                .count() as u64;
            sum.not_extracted = with_wire.saturating_sub(sum.extracted + sum.unusable);
            diags.push(parasitics_note(&sum));
            let mut model = WireModel {
                nets: vec![None; nn],
                stored_only: true,
                ..WireModel::default()
            };
            model.set(&all, built);
            model.add_unusable(&unusable);
            para_at = Some((para.id(), para.version()));
            para_bound = para.bound();
            if let (Some(b), Some(c)) = (&cfg.buffered, &classes) {
                let pieces = rows_without_wire(
                    &NoWireIn {
                        graph: &graph,
                        lib: &lib,
                        clk: &clk,
                        info: &info,
                        res: &res,
                        model: &*b.model,
                        classes: c,
                        stored: Some(p),
                    },
                    &all,
                )?;
                bufnets.install(nn, &pieces);
            }
            Some(model)
        } else {
            if let (Some(b), Some(c)) = (&cfg.buffered, &classes) {
                let nets: Vec<u32> = (0..u32::try_from(nn).unwrap_or(NONE)).collect();
                let pieces = rows_without_wire(
                    &NoWireIn {
                        graph: &graph,
                        lib: &lib,
                        clk: &clk,
                        info: &info,
                        res: &res,
                        model: &*b.model,
                        classes: c,
                        stored: None,
                    },
                    &nets,
                )?;
                bufnets.install(nn, &pieces);
            }
            None
        };
        if cfg.buffered.is_some() {
            diags.push(buffered_note(&bufnets, &graph, &clk, src.names()));
        }
        // Stored parasitics are read whatever the wire knob, and no wire model reads a load that
        // comes from the other side of a block boundary.
        if cfg.seeding.is_some() && stored.is_some() {
            return Err(Diagnostic::new(
                crate::codes::BOUNDARY_LUMPED,
                "boundary seeds are given to a timer that reads stored parasitics",
            ));
        }

        drop(phase);
        // The scenarios after the first: the library of their corner (one per corner) and the
        // loads it gives. Everything else of them is values, made by the first update.
        let phase = live.phase("scenarios");
        let mut packs: Vec<(usize, std::sync::Arc<PackedLib>)> = vec![(corner0, lib.clone())];
        let mut sv: Vec<ScenarioState> = vec![ScenarioState::new(lib.clone(), loads, &graph)];
        for s in views.scenarios.iter().skip(1) {
            let c = views.corner_of(s)?;
            let lib_k = if let Some(p) = packs.iter().find(|p| p.0 == c) {
                p.1.clone()
            } else {
                let (p, _) = if c == 0 {
                    PackedLib::build_with_job(libs, job)?
                } else {
                    PackedLib::build_corner(libs, &views.corners[c], job)?
                };
                let a = std::sync::Arc::new(p);
                packs.push((c, a.clone()));
                a
            };
            let loads_k = if std::sync::Arc::ptr_eq(&lib_k, &lib) {
                sv[0].loads.clone()
            } else {
                let mut l =
                    craft_kernel::map_range(nn, |n| net_load(&graph, &lib_k, &res, &info, n));
                add_seed_loads(&mut l, &bseeds);
                l
            };
            sv.push(ScenarioState::new(lib_k, loads_k, &graph));
        }
        drop(phase);
        // The latency annotations of the design, resolved to vertices. Their notes are the last
        // of the build notes (`annot_notes`).
        let annot = crate::annot::resolve(&annot_table(&*src), &*src, &graph, &res);
        res.lat_index.set_annotations(annot.rows.clone());
        let annot_table = src
            .as_netlist()
            .and_then(|nl| crate::incr::table_arc(nl.design()));
        let annot_notes = annot.notes();
        let annot_count = annot_notes.len();
        diags.extend(annot_notes);
        let timer = Timer {
            src,
            scenarios: views.scenarios.clone(),
            sv,
            cur: 0,
            notes_merged: Vec::new(),
            path_notes_merged: Vec::new(),
            graph,
            res,
            qlog,
            res_notes,
            case_notes,
            case_pins,
            stale_cause: crate::incr::why::FullCause::FirstBuild,
            run_cause: None,
            trace_notes,
            kept_checked: 0,
            patch_checked: 0,
            clock_checked: 0,
            clock_dirty: false,
            #[cfg(test)]
            force_keep: false,
            clk,
            modes: clock_modes,
            info,
            drives,
            in_delays,
            out_delays,
            rel,
            endpoints,
            constrained,
            clk_reach,
            tied: tied_bits,
            reach,
            latch_ix,
            port_nets,
            wire: wire_model,
            mode,
            wave: mode == DelayMode::Correlate,
            iters: u32::try_from(knobs.ceff_iterations).unwrap_or(1),
            grain: usize::try_from(knobs.grain).unwrap_or(1),
            paths_per_endpoint: usize::try_from(knobs.paths_per_endpoint).unwrap_or(1),
            ep_of,
            stats: IncrStats::default(),
            knobs: knobs.clone(),
            wire_knobs: wire.clone(),
            clock_mode: match knobs.clocks.as_str() {
                "propagated" => "propagated",
                "ideal" => "ideal",
                _ => "sdc",
            },
            buffered: cfg.buffered.clone(),
            classes,
            bufnets,
            fanout_fallback: cfg.fanout_fallback,
            limit_margin: cfg.limit_margin,
            cut_blocks: cfg.cut_blocks,
            seeding: cfg.seeding.clone(),
            bseeds,
            wire_ctx,
            rc_corner,
            stored,
            bound: None,
            para_at,
            para_bound,
            place_at,
            density_made: false,
            build_notes: diags.clone(),
            annot_notes: annot_count,
            annot_gone: (annot.pin_gone.len(), annot.clock_gone.len()),
            annot_table,
            notes_res,
            notes_loose,
            loose_noted,
            failed: None,
            partial: false,
            walked: std::sync::atomic::AtomicU64::new(0),
            path_points: PathPoints::Keep,
            points_built: std::sync::atomic::AtomicU64::new(0),
            latches,
            latch_cap: u32::try_from(knobs.latch_iterations)
                .unwrap_or(u32::MAX)
                .saturating_add(u32::try_from(n_latches).unwrap_or(u32::MAX)),
            full_runs: 0,
            last_eval: BTreeMap::new(),
            cone_scratch: crate::incr::cone::ConeScratch::default(),
            cone_stats: crate::incr::cone::ConeStats::default(),
        };
        Ok((timer, diags))
    }

    /// Runs the forward and the backward pass over the whole graph.
    ///
    /// A graph that topology edits left with vertices in overflow lists is renumbered in
    /// place first (`incr::renumber`), so the vertex IDs a caller held before may name other
    /// pins after it. One charge of `job` per level and pass, and one per slot of a
    /// renumbering. The notes of the run (the wire fallbacks, `TIM0505`,
    /// `TIM0507`) are in [`Timer::notes`] afterwards.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; `TIM0001` when the arrays outgrow 32 bits; an
    /// invariant error when a renumbered graph does not fit 32 bits.
    pub fn update_full(&mut self, job: &Job) -> Result<(), Diagnostic> {
        self.usable()?;
        if self.graph.overflow_len() > 0 {
            self.renumber_in_place(job)?;
        }
        let all: Vec<usize> = (0..self.sv.len()).collect();
        self.update_values_of(&all, job)?;
        for s in all {
            self.at(s, |t| t.settle_cone_check(job))?;
        }
        Ok(())
    }

    /// Runs the forward and the backward pass over the whole graph as it is laid out.
    ///
    /// # Errors
    /// As [`Timer::update_full`], without the renumbering.
    #[allow(
        clippy::too_many_lines,
        reason = "the passes, then one note per finding"
    )]
    /// The clock pre-pass: the latency and slew of the propagated clocks at every pin of the
    /// clock network, from the current graph. The one place that computes them.
    pub(crate) fn clock_pre_pass(&mut self, job: &Job) -> Result<(), Diagnostic> {
        self.sv[self.cur].ct = crate::prop::clock::ClockTimes::default();
        self.sv[self.cur].clock_times = ClockTimesState::OutOfDate;
        self.sv[self.cur].ct =
            crate::prop::clock::pre_pass(&self.env(), &self.modes, self.grain, job)?;
        self.sv[self.cur].clock_times = ClockTimesState::Current;
        Ok(())
    }

    /// A full run of the scenario in place.
    pub(crate) fn update_values(&mut self, job: &Job) -> Result<(), Diagnostic> {
        self.update_values_of(&[self.cur], job)
    }

    /// A full run of the scenarios `list` (ascending) in one pass over the levels, forward
    /// and backward: the passes of `prop` run the scenarios inside each level task. Each
    /// scenario ends with the values, arc delays and notes of a run on its own, at any thread
    /// count. The scenario in place is the same after.
    ///
    /// The latch iteration runs the rounds of all scenarios together; a scenario that
    /// settled leaves the rounds, so its values are those of its own last round.
    pub(crate) fn update_values_of(&mut self, list: &[usize], job: &Job) -> Result<(), Diagnostic> {
        let _phase = job.live().phase("delay");
        let mut g = crate::scenario::CurGuard::set(self, self.cur);
        g.update_values_in(list, job)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the passes of all scenarios in order"
    )]
    fn update_values_in(&mut self, list: &[usize], job: &Job) -> Result<(), Diagnostic> {
        use crate::prop::bwd::{BwdJob, backward_many};
        use crate::prop::fwd::{FwdJob, FwdOut, forward_many};
        let n = list.len();
        // The cause: the caller's, else why the values are stale, else a full update of values
        // that were current (`update_full`).
        let cause = self.run_cause.take().unwrap_or_else(|| {
            if list.iter().any(|&s| self.sv[s].stale) {
                self.stale_cause
            } else {
                crate::incr::why::FullCause::UpdateFull
            }
        });
        self.stats.full_by_cause[cause as usize] += 1;
        // Stale until the end: an error on the way leaves the arrays empty.
        for &s in list {
            let st = &mut self.sv[s];
            st.stale = true;
            st.figures.invalidate();
            st.runs += 1;
        }
        self.full_runs += 1;
        // The clock pre-pass: the propagated clocks, before any data arrival reads them.
        for &s in list {
            self.cur = s;
            self.clock_pre_pass(job)?;
        }
        let mut vals: Vec<Values> = list
            .iter()
            .map(|&s| std::mem::take(&mut self.sv[s].vals))
            .collect();
        // The time borrowing iteration of latches: a forward pass per round, from the first
        // departures (`initial`).
        let mut firsts: Vec<Seeds> = Vec::with_capacity(n);
        let mut olds: Vec<Seeds> = Vec::with_capacity(n);
        let mut lasts: Vec<Vec<u32>> = vec![vec![0; self.latches.len()]; n];
        for (k, &s) in list.iter().enumerate() {
            self.cur = s;
            let seeds = initial(
                &self.check_env_of(&TagTable::new(), &vals[k]),
                &self.latches,
                &self.endpoints,
            );
            firsts.push(seeds.clone());
            let st = &mut self.sv[s];
            st.latch_trace = None;
            olds.push(std::mem::replace(&mut st.seeds, seeds));
            st.unsettled.clear();
            st.clipped.clear();
            st.untimed.clear();
        }
        let mut tags: Vec<TagTable> = (0..n).map(|_| TagTable::new()).collect();
        let mut fwds: Vec<Option<FwdOut>> = (0..n).map(|_| None).collect();
        let mut rounds = vec![0_u32; n];
        let mut active: Vec<usize> = (0..n).collect();
        let mut round = 0;
        while !active.is_empty() {
            round += 1;
            for &k in &active {
                tags[k] = TagTable::new();
            }
            let outs = {
                let this = &*self;
                let mut jobs: Vec<FwdJob<'_, '_>> = Vec::with_capacity(active.len());
                for (k, (v, t)) in vals.iter_mut().zip(tags.iter_mut()).enumerate() {
                    if active.contains(&k) {
                        jobs.push(FwdJob {
                            env: this.env_of(list[k]),
                            vals: v,
                            tags: t,
                        });
                    }
                }
                forward_many(&mut jobs, this.grain, job)?
            };
            for (&k, o) in active.iter().zip(outs) {
                fwds[k] = Some(o);
                rounds[k] = round;
            }
            let mut next_active = Vec::new();
            for &k in &active {
                let s = list[k];
                self.cur = s;
                match self.latch_step(&tags[k], &vals[k], round) {
                    Step::Settled => {}
                    Step::Round(next, clipped) => {
                        let moved = changed(&self.sv[s].seeds, &next);
                        self.note_moves(&mut lasts[k], &moved, round);
                        self.sv[s].seeds = next;
                        self.clip_more(&clipped);
                        next_active.push(k);
                    }
                    Step::Stop(unsettled) => {
                        self.sv[s].untimed =
                            behind(&self.graph, &self.latches, &unsettled, &self.ep_of);
                        self.sv[s].unsettled = unsettled;
                    }
                }
            }
            active = next_active;
        }
        // The latches whose borrow differs from the one before this update: the readers that
        // keep slews across edits take their outputs (`DrcReady::take_latch_moves`).
        for (k, &s) in list.iter().enumerate() {
            let moved = changed(&olds[k], &self.sv[s].seeds);
            let outs: Vec<u32> = self
                .latches
                .iter()
                .filter(|l| moved.binary_search(&l.d.0).is_ok())
                .flat_map(|l| l.outs.iter().map(|q| q.0))
                .collect();
            self.sv[s]
                .latch_moved
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(outs);
        }
        let fwds: Vec<FwdOut> = fwds
            .into_iter()
            .map(|f| f.ok_or_else(|| invariant("a scenario has no forward pass")))
            .collect::<Result<_, _>>()?;
        let mut inits = Vec::with_capacity(n);
        for (k, &s) in list.iter().enumerate() {
            self.cur = s;
            let mut init = endpoint_requirements(
                &self.check_env_of(&tags[k], &vals[k]),
                &self.endpoints,
                self.grain,
            );
            for &e in &self.sv[s].untimed {
                init[e as usize].clear();
            }
            inits.push(init);
        }
        {
            let this = &*self;
            let mut jobs: Vec<BwdJob<'_>> = vals
                .iter_mut()
                .zip(&inits)
                .zip(&tags)
                .zip(&fwds)
                .map(|(((v, i), t), f)| {
                    BwdJob::new(
                        crate::prop::exc::Stepper {
                            res: &this.res,
                            tags: t,
                        },
                        i,
                        v,
                        &f.arc_delay,
                    )
                })
                .collect();
            backward_many(&this.graph, &mut jobs, this.grain, job)?;
        }
        let each = vals.into_iter().zip(tags).zip(fwds).zip(inits);
        for (k, (((v, t), f), init)) in each.enumerate() {
            let s = list[k];
            self.cur = s;
            let st = &mut self.sv[s];
            st.vals = v;
            st.tags = t;
            st.latch_rounds = rounds[k];
            st.latch_trace = (st.unsettled.is_empty() && st.clipped.is_empty()).then(|| {
                crate::incr::latch_fast::LatchTrace {
                    init: std::mem::take(&mut firsts[k]),
                    last: std::mem::take(&mut lasts[k]),
                }
            });
            st.latch_start.clear();
            st.latch_seen.clear();
            st.tag_levels = crate::incr::tag_levels::TagLevels::from_slots(
                &self.graph,
                &st.vals,
                st.tags.len(),
            );
            st.arc_delay = f.arc_delay;
            st.v_dropped = f.dropped;
            st.v_fallbacks = f.fallbacks;
            st.init = init;
            st.stale = false;
            st.clock_unread = false;
            st.pending = Pending::default();
            st.notes_stale = true;
        }
        Ok(())
    }

    /// What the checks read, over the tags and values `tags` and `vals`.
    pub(crate) fn check_env_of<'a>(&'a self, tags: &'a TagTable, vals: &'a Values) -> CheckEnv<'a> {
        CheckEnv {
            graph: &self.graph,
            lib: &self.sv[self.cur].lib,
            calc: calc(self.mode) as &dyn DelayCalc,
            res: &self.res,
            clk: &self.clk,
            ct: &self.sv[self.cur].ct,
            rel: &self.rel,
            tags,
            vals,
            out_delays: &self.out_delays,
            hold_off: self.buffered.is_some(),
            boundary: &self.bseeds,
        }
    }

    /// What the time borrowing iteration does after round `round` (from 1), a forward pass
    /// with the seeds `self.sv[self.cur].seeds` that gave `tags` and `vals`. The departures of the pass are
    /// made monotone with the seeds (`checks::latch::monotone`). Past one round per latch
    /// (SS92 Theorem 2.9, p. 126: with a solution the late departures settle by then), a latch
    /// whose late departure still rises is on a loop with no solution (Lemma 2.7, p. 126) and
    /// is clipped at the end of its window (Section 5, p. 131). The iteration stops when the
    /// departures are the seeds bit for bit, stops with the latches that still change when the
    /// round is the last allowed (the number of latches plus `timing.latch_iterations`), or
    /// goes on.
    pub(crate) fn latch_step(&self, tags: &TagTable, vals: &Values, round: u32) -> Step {
        if self.latches.is_empty() {
            return Step::Settled;
        }
        let ce = self.check_env_of(tags, vals);
        let mut next = monotone(
            &self.sv[self.cur].seeds,
            &seeds(&ce, &self.latches, &self.endpoints),
        );
        let mut clipped = Vec::new();
        if round as usize > self.latches.len() {
            clipped = rising(&self.sv[self.cur].seeds, &next);
            clip(&mut next, &clipped);
        }
        let moved = changed(&self.sv[self.cur].seeds, &next);
        if moved.is_empty() {
            Step::Settled
        } else if round >= self.latch_cap {
            Step::Stop(moved)
        } else {
            Step::Round(next, clipped)
        }
    }

    /// Adds the data pins `ds` to those clipped at the end of the window.
    pub(crate) fn clip_more(&mut self, ds: &[u32]) {
        self.sv[self.cur].clipped.extend_from_slice(ds);
        self.sv[self.cur].clipped.sort_unstable();
        self.sv[self.cur].clipped.dedup();
    }

    /// The clock side: constraints, network and propagated values.
    pub(crate) fn clocks(&self) -> crate::prop::clock::ClockView<'_> {
        crate::prop::clock::ClockView {
            res: &self.res,
            clk: &self.clk,
            ct: &self.sv[self.cur].ct,
        }
    }

    /// What both passes read, in the scenario in place.
    pub(crate) fn env(&self) -> Env<'_> {
        self.env_of(self.cur)
    }

    /// What both passes read in scenario `s`: the shared graph and constraints and the library,
    /// loads, clock values and seeds of that scenario.
    pub(crate) fn env_of(&self, s: usize) -> Env<'_> {
        let st = &self.sv[s];
        Env {
            graph: &self.graph,
            lib: &st.lib,
            calc: calc(self.mode),
            res: &self.res,
            clk: &self.clk,
            ct: &st.ct,
            info: &self.info,
            loads: &st.loads,
            drives: &self.drives,
            wire: self.wire.as_ref(),
            bufnets: &self.bufnets,
            wave: self.wave,
            iters: self.iters,
            names: self.src.names(),
            in_delays: &self.in_delays,
            seeds: &st.seeds,
            boundary: &self.bseeds,
            exc_states: usize::try_from(self.knobs.exc_states).unwrap_or(usize::MAX),
        }
    }

    /// Makes the notes of every scenario whose values changed since they were made. The values
    /// must be up to date.
    pub(crate) fn settle_notes(&mut self) -> Result<(), Diagnostic> {
        for s in 0..self.sv.len() {
            if self.sv[s].notes_stale {
                self.at(s, |t| {
                    t.make_notes();
                    t.sv[t.cur].notes_stale = false;
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    /// The notes of the values as they are: the wire fallbacks, `TIM0503`,
    /// `TIM0504`, `TIM0505`, `TIM0507`, `TIM0508`, `TIM0510`, `TIM0511` and `TIM0513`. Built
    /// from what each vertex found, in the order of `Graph::key` (the vertex order of a graph
    /// as built), so an incremental update gives the notes of a full one.
    #[allow(clippy::too_many_lines, reason = "one note per finding")]
    pub(crate) fn make_notes(&mut self) {
        let names = self.src.names();
        // The vertices and the endpoints in the order of a graph as built.
        let moved = self.graph.edited;
        let order: Vec<u32> = if moved {
            self.graph.canonical()
        } else {
            Vec::new()
        };
        let mut ends: Vec<usize> = (0..self.endpoints.len()).collect();
        if moved {
            ends.sort_by_key(|&i| self.graph.key(self.endpoints[i].vertex.0));
        }
        let mut log = FallbackLog::default();
        if let Some(w) = &self.wire {
            let mut done = BTreeSet::new();
            for &(n, f) in &w.fallbacks {
                if done.insert((f as usize, n)) {
                    log.record(f, &names.net(self.graph.nets.name_id[n as usize]));
                }
            }
        }
        let mut seen: BTreeSet<(usize, u32)> = BTreeSet::new();
        let fbs_in_order: Vec<&VFallbacks> = if moved {
            order
                .iter()
                .filter_map(|v| self.sv[self.cur].v_fallbacks.get(v))
                .collect()
        } else {
            self.sv[self.cur].v_fallbacks.values().collect()
        };
        for fbs in fbs_in_order {
            for &(f, net, resid) in fbs {
                if seen.insert((f as usize, net)) {
                    let name = names.net(self.graph.nets.name_id[net as usize]);
                    let detail = resid.map(|r| f.detail(r));
                    log.record_with(f, &name, detail.as_deref());
                }
            }
        }
        let mut notes = Vec::new();
        if self.sv[self.cur].tags.states().len() > 1 {
            notes.push(Diagnostic::new(
                EXC_STATES,
                format!(
                    "{} exception states (the empty one included) split the {} tags of the \
                     design; `timing.exc_states` allows {}",
                    self.sv[self.cur].tags.states().len(),
                    self.sv[self.cur].tags.len(),
                    self.knobs.exc_states
                ),
            ));
        }
        notes.extend(log.notes());
        let timed = |i: usize| {
            self.constrained[i]
                && self.sv[self.cur]
                    .untimed
                    .binary_search(&u32::try_from(i).unwrap_or(NONE))
                    .is_err()
        };
        // Endpoints with no slack: no launch reaches them, only launches of clocks in other
        // clock groups than every capture clock, or only false paths.
        let (mut unreached, mut grouped, mut falsed): (Vec<String>, Vec<String>, Vec<String>) =
            (Vec::new(), Vec::new(), Vec::new());
        let mut loose: Vec<String> = Vec::new();
        // With a buffered-net model: the endpoints with a hold check and no setup check. Launches
        // reach them; with the model off they have a hold slack and `TIM0503`.
        let mut hold_only: Vec<String> = Vec::new();
        let hold_env = self.check_env_of(&self.sv[self.cur].tags, &self.sv[self.cur].vals);
        for i in ends.iter().copied().filter(|&i| timed(i)) {
            let v = self.endpoints[i].vertex;
            if El::ALL.iter().any(|&el| self.slack_of(v, el).is_some()) {
                continue;
            }
            let name = format!("`{}`", names.pin(self.graph.vertex_src[v.0 as usize]));
            let ep = &self.endpoints[i];
            if self.buffered.is_some() && crate::checks::flop::has_hold_check(&hold_env, ep) {
                if !self.dropped(i, El::Late) {
                    hold_only.push(name);
                }
                continue;
            }
            if self.groups_only(i) {
                grouped.push(name);
            } else if El::ALL.iter().any(|&el| self.dropped(i, el)) {
                falsed.push(name);
            } else if ep.kind == EndKind::Output && !self.out_delays.contains_key(&ep.vertex) {
                // An output port without an output delay has only the checks of maximum
                // delays; with none that applies (and no false path that removed one) it has
                // no capture clock.
                loose.push(name);
            } else {
                unreached.push(name);
            }
        }
        // With a buffered-net model no hold is timed: one warning with the count, in place of
        // the hold side of the loop below, which would name every endpoint.
        if self.buffered.is_some() {
            let held = craft_kernel::compact(self.endpoints.len(), |i| {
                timed(i) && crate::checks::flop::has_hold_check(&hold_env, &self.endpoints[i])
            });
            if !held.is_empty() {
                notes.push(Diagnostic::new(
                    BUFFERED_HOLD_NOT_TIMED,
                    format!(
                        "the hold checks of {} endpoints are not timed: `timing.buffered` is on, and \
                         hold is not timed on a timer with the buffered-net model",
                        held.len()
                    ),
                ));
            }
        }
        // An endpoint with a slack for one kind only.
        for (el, name, other) in [
            (El::Late, "setup", El::Early),
            (El::Early, "hold", El::Late),
        ] {
            if el == El::Early && self.buffered.is_some() {
                continue;
            }
            let mut missing: Vec<String> = ends
                .iter()
                .copied()
                .filter(|&i| timed(i))
                .filter(|&i| {
                    let v = self.endpoints[i].vertex;
                    self.slack_of(v, el).is_none()
                        && self.slack_of(v, other).is_some()
                        && !self.dropped(i, el)
                })
                .map(|i| {
                    format!(
                        "`{}`",
                        names.pin(self.graph.vertex_src[self.endpoints[i].vertex.0 as usize])
                    )
                })
                .collect();
            if el == El::Late {
                missing.append(&mut hold_only);
            }
            if !missing.is_empty() {
                notes.push(Diagnostic::new(
                    CHECK_KIND_MISSING,
                    format!(
                        "{} endpoints have no {name} check; first: {}",
                        missing.len(),
                        missing
                            .iter()
                            .take(LISTED)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
        }
        let dropped: Vec<usize> = if moved {
            order.iter().map(|&v| v as usize).collect()
        } else {
            (0..self.sv[self.cur].v_dropped.len()).collect()
        };
        let ports: Vec<String> = dropped
            .into_iter()
            .filter(|&v| self.sv[self.cur].v_dropped.get(v).copied().unwrap_or(false))
            .map(|v| format!("`{}`", names.pin(self.graph.vertex_src[v])))
            .collect();
        if !ports.is_empty() {
            notes.push(Diagnostic::new(
                INPUT_DELAY_DROPPED,
                format!(
                    "{} input ports have an input delay for an edge on which the driving cell \
                     has no delay table; the delay is dropped; first: {}",
                    ports.len(),
                    ports
                        .iter()
                        .take(LISTED)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        if !self.sv[self.cur].clipped.is_empty() {
            let cut: Vec<String> = self
                .latches
                .iter()
                .filter(|l| self.sv[self.cur].clipped.binary_search(&l.d.0).is_ok())
                .map(|l| {
                    let pin = names.pin(self.graph.vertex_src[l.d.0 as usize]);
                    format!(
                        "`{}`",
                        craft_core::hier_name::split_pin(&pin).map_or(pin.as_str(), |(i, _)| i)
                    )
                })
                .collect();
            notes.push(Diagnostic::new(
                LATCH_LOOP_CLIPPED,
                format!(
                    "{} latches are on a loop of latches with no fixed point: their borrow is \
                     clipped at the end of the window and their setup check fails; first: {}",
                    cut.len(),
                    cut.iter()
                        .take(LISTED)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        if !self.sv[self.cur].unsettled.is_empty() {
            let stuck: Vec<String> = self
                .latches
                .iter()
                .filter(|l| self.sv[self.cur].unsettled.binary_search(&l.d.0).is_ok())
                .map(|l| {
                    let pin = names.pin(self.graph.vertex_src[l.d.0 as usize]);
                    format!(
                        "`{}`",
                        craft_core::hier_name::split_pin(&pin).map_or(pin.as_str(), |(i, _)| i)
                    )
                })
                .collect();
            notes.push(Diagnostic::new(
                LATCH_UNSETTLED,
                format!(
                    "latch time borrowing did not settle in {} rounds: the borrow of {} latches \
                     still changed, so the {} endpoints behind them are not timed; first: {}",
                    self.sv[self.cur].latch_rounds,
                    stuck.len(),
                    self.sv[self.cur].untimed.len(),
                    stuck
                        .iter()
                        .take(LISTED)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        if !grouped.is_empty() {
            notes.push(Diagnostic::new(
                GROUPS_ONLY,
                format!(
                    "{} endpoints are reached only by clocks in other clock groups than their \
                     capture clocks and are not timed; first: {}",
                    grouped.len(),
                    first_names(&grouped)
                ),
            ));
        }
        if !loose.is_empty() {
            notes.push(loose_note(loose.len(), &first_names(&loose)));
        }
        if !falsed.is_empty() {
            notes.push(Diagnostic::new(
                FALSE_ONLY,
                format!(
                    "{} endpoints are reached only by false paths and are not timed; first: {}",
                    falsed.len(),
                    first_names(&falsed)
                ),
            ));
        }
        if !unreached.is_empty() {
            notes.push(Diagnostic::new(
                NO_LAUNCH,
                format!(
                    "{} endpoints have a capture clock and no launch reaches them; first: {}",
                    unreached.len(),
                    unreached
                        .iter()
                        .take(LISTED)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        notes.extend(crate::prop::clock::value_notes(
            &self.res,
            &self.clk,
            &self.sv[self.cur].ct,
            names,
            &self.graph,
        ));
        self.sv[self.cur].notes = notes;
    }

    /// Whether a tag at endpoint `i` has captures for `el` that false paths drop
    /// (`checks::flop::false_only`).
    fn dropped(&self, i: usize, el: El) -> bool {
        if self.res.exceptions.is_empty() {
            return false;
        }
        let ep = &self.endpoints[i];
        let ce = self.check_env_of(&self.sv[self.cur].tags, &self.sv[self.cur].vals);
        self.slots(ep.vertex).any(|s| {
            self.sv[self.cur]
                .tags
                .get(self.sv[self.cur].vals.tag_slots[s])
                .is_some_and(|t| crate::checks::flop::false_only(&ce, ep, &t, s, el))
        })
    }

    /// The tag a path has at a vertex from the one it has one arc before (`prop::exc`).
    pub(crate) fn stepper(&self) -> crate::prop::exc::Stepper<'_> {
        crate::prop::exc::Stepper {
            res: &self.res,
            tags: &self.sv[self.cur].tags,
        }
    }

    /// Whether endpoint `i` has launches and every one is of a clock in another clock group
    /// than every capture clock of the endpoint.
    fn groups_only(&self, i: usize) -> bool {
        let ep = &self.endpoints[i];
        let captures: Vec<crate::types::ClockId> = if ep.kind == EndKind::Output {
            self.out_delays.get(&ep.vertex).map_or_else(Vec::new, |r| {
                self.res.io_delays[r.clone()]
                    .iter()
                    .map(|d| d.clock)
                    .collect()
            })
        } else {
            ep.check
                .iter()
                .flat_map(|a| {
                    self.clk
                        .pins_at(VertexId(self.graph.arcs.from[a.0 as usize]))
                        .iter()
                        .map(|p| p.1)
                })
                .collect()
        };
        let slots = self.slots(ep.vertex);
        !slots.is_empty()
            && !captures.is_empty()
            && slots.into_iter().all(|s| {
                self.sv[self.cur]
                    .tags
                    .get(self.sv[self.cur].vals.tag_slots[s])
                    .is_some_and(|t| captures.iter().all(|&c| self.rel.exclusive(t.clock, c)))
            })
    }

    /// Brings every value of the scenario in place up to date: a full update when its state is
    /// stale, otherwise the propagation that a sync left pending.
    pub(crate) fn ensure(&mut self) -> Result<(), Diagnostic> {
        self.update_scenarios(&[self.cur], &Job::new(None))
    }

    /// The diagnostics of the last build of the graph and the constraints: by
    /// [`Timer::new`], or by a [`Timer::sync`] that had to build again. A sync that patched a
    /// resolution (`incr::patch_res`) refreshes only the notes the resolution made and the note
    /// of the endpoints with no capture clock; the others are those of the build.
    #[must_use]
    pub fn build_notes(&self) -> &[Diagnostic] {
        &self.build_notes
    }

    /// The notes of the values of every scenario, once every value is up to date (with more
    /// than one scenario each message starts with the name of its scenario, and the notes come
    /// in scenario order): the wire
    /// fallbacks, `TIM0503`, `TIM0504`, `TIM0505`, `TIM0507`, `TIM0508`, `TIM0510` and `TIM0511`.
    ///
    /// # Errors
    /// The errors of [`Timer::update`].
    pub fn notes(&mut self) -> Result<&[Diagnostic], Diagnostic> {
        self.update(&Job::new(None))?;
        self.settle_notes()?;
        self.notes_merged = self.merged(|st| &st.notes);
        Ok(&self.notes_merged)
    }

    /// The rounds of the time borrowing iteration of latches in the last update of scenario
    /// `sc`, once its values are up to date: at least 1, and at least 2 when the data of some
    /// latch leaves later than in the first round (every latch starts at its opening edge).
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; the errors of
    /// [`Timer::update`].
    pub fn latch_rounds(&mut self, sc: Scenario) -> Result<u32, Diagnostic> {
        let s = self.ready_scenario(sc)?;
        Ok(self.sv[s].latch_rounds)
    }

    /// The bytes the timer holds, each array at the size of its rows: the values and the arc
    /// delays of the scenarios, the per-vertex, per-arc and per-net arrays of the graph, and the
    /// wire models (a model behind a shared pointer is counted at the size of its row). The
    /// rows of the fanin and fanout tables and the tables inside a model are not counted
    /// apart from their arcs and nets.
    #[must_use]
    pub fn value_bytes(&self) -> u64 {
        use std::mem::size_of;
        let scenarios: usize = self
            .sv
            .iter()
            .map(|s| s.vals.bytes() + s.arc_delay.bytes())
            .sum();
        let g = &self.graph;
        let graph = (g.vlevel.len() + g.src_vertex.len()) * size_of::<u32>()
            + g.vertex_src.len() * size_of::<crate::source::SrcPin>()
            + g.arcs.len()
                * (2 * size_of::<u32>()
                    + size_of::<crate::graph::ArcKind>()
                    + 2
                    + 2 * size_of::<u32>())
            + g.models.len() * size_of::<crate::delay::ArcModel>()
            + g.nets.driver.len() * 2 * size_of::<u32>();
        let wire = self.wire.as_ref().map_or(0, |w| {
            w.nets.len() * size_of::<Option<std::sync::Arc<crate::para::NetWire>>>()
                + w.nets.iter().flatten().count() * size_of::<crate::para::NetWire>()
        });
        (scenarios + graph + wire) as u64
    }

    /// The endpoints, in vertex order.
    #[must_use]
    pub fn endpoints(&self) -> &[Endpoint] {
        &self.endpoints
    }

    /// Whether endpoint `i` has a capture clock; one that has none has no slack.
    #[must_use]
    pub fn is_constrained(&self, i: usize) -> bool {
        self.constrained.get(i).copied().unwrap_or(false)
    }

    /// The gain unit of the tree regime of a net that cell `id` drives in gain mode
    /// ([`PackedLib::tree_unit_ff`] of the first scenario); the unit of the cell itself in
    /// another mode, which has no tree.
    #[must_use]
    pub fn tree_unit_ff(&self, id: craft_core::id::LibCellId) -> f64 {
        self.sv[0].lib.tree_unit_ff(id)
    }

    /// The tree regime of gain mode at the target gain `target` on the library of the first
    /// scenario, whatever the mode of this timer ([`crate::delay::gain::TreeRegime`]).
    ///
    /// # Errors
    /// `TIM0308` when the library set has no buffer.
    pub fn tree_regime(
        &self,
        libs: &craft_db::LibSet,
        target: f64,
    ) -> Result<crate::delay::gain::TreeRegime, Diagnostic> {
        crate::delay::gain::TreeRegime::new(libs, &self.sv[0].lib, target)
    }

    /// The graph.
    #[must_use]
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Whether the graph holds any latch endpoints for time borrowing.
    #[must_use]
    pub fn has_latches(&self) -> bool {
        !self.latches.is_empty()
    }

    /// The cells and nets that stay as they are, as design instances and nets: the instances
    /// that carry the keep flag, then the cells and nets the constraints mark `set_dont_touch`,
    /// in command order (a later `false` unmarks). Every design net of a marked flat net is
    /// marked. Empty for a source that is not the netlist.
    #[must_use]
    pub fn dont_touch(&self) -> craft_db::dont_touch::DontTouch {
        use crate::cons::Touch;
        let mut out = craft_db::dont_touch::DontTouch::none();
        let Some(nl) = self.src.as_netlist() else {
            return out;
        };
        // The keep flag of the netlist is the first mark; a later `set_dont_touch false` of the
        // constraints may still unmark it.
        for i in nl.kept_insts() {
            out.set_inst(i, true);
        }
        for rec in &self.res.dont_touch {
            match rec.object {
                Touch::Cell(c) => {
                    if let Some(i) = nl.inst_of_cell(c) {
                        out.set_inst(i, rec.value);
                    }
                }
                Touch::Net(n) => {
                    for &d in nl.members_of(n) {
                        out.set_net(craft_core::id::NetId::new(d), rec.value);
                    }
                }
            }
        }
        out
    }

    /// The resolved constraints.
    #[must_use]
    pub fn resolved(&self) -> &Resolved {
        &self.res
    }

    /// The late load in fF that the sink vertices `sinks` put on a net in the corner of
    /// scenario `sc`: the input capacitances of the sink pins for the larger edge plus the late
    /// load of the output ports among them, as `net_load` sums them.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have.
    pub fn sinks_load_ff(&self, sc: Scenario, sinks: &[u32]) -> Result<f64, Diagnostic> {
        let s = usize::from(self.one_scenario(sc)?);
        let l = sinks_load(
            &self.sv[s].lib,
            &self.res,
            &self.info,
            sinks.iter().copied(),
            None,
        );
        Ok(l.pin[0].max(l.pin[1]) + l.port[El::Late.idx()])
    }

    /// The load in fF that the seeded endpoints of the boundary put on flat net `n`: the pin
    /// capacitance and the late port load summed per edge, as [`add_seed_loads`] adds them,
    /// then the larger edge; 0 for a net with none. A reader of the load at the sinks of a net
    /// adds it, since a seeded endpoint is no sink vertex of it. Work: a binary search in the
    /// seeded loads, which are sorted by net.
    #[must_use]
    pub(crate) fn seeded_load_ff(&self, n: usize) -> f64 {
        let loads = &self.bseeds.loads;
        let first = loads.partition_point(|(k, _)| *k < n);
        let (mut pin, mut port) = ([0.0_f64; 2], 0.0_f64);
        for (_, l) in loads[first..].iter().take_while(|(k, _)| *k == n) {
            for rf in Rf::ALL {
                pin[rf.idx()] += l.pin[rf.idx()];
            }
            port += l.port[El::Late.idx()];
        }
        pin[0].max(pin[1]) + port
    }

    /// How net `n` is read: the one accessor of the loads and net hops, as `Env::net_hop`.
    #[must_use]
    pub(crate) fn net_hop(&self, n: usize) -> NetHop<'_> {
        hop_of(&self.bufnets, self.wire.as_ref(), &self.graph.nets.tie, n)
    }

    /// The nets the buffered-net model times, in net order: empty with the model off.
    #[must_use]
    pub fn buffered_nets(&self) -> Vec<u32> {
        self.bufnets.nets()
    }

    /// The buffers and their area in um^2 the buffered-net model counts on net `n`; `None` for
    /// a net it does not time.
    #[must_use]
    pub fn buffered_cost(&self, n: u32) -> Option<(u32, f64)> {
        self.bufnets
            .get(n as usize)
            .map(|b| (b.buffers(), b.area_um2()))
    }

    /// The clock network.
    #[must_use]
    pub fn clock_net(&self) -> &ClockNet {
        &self.clk
    }

    /// The tags of scenario `sc`, once its values are up to date.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; the errors of
    /// [`Timer::update`].
    pub fn tags(&mut self, sc: Scenario) -> Result<&TagTable, Diagnostic> {
        let s = self.ready_scenario(sc)?;
        Ok(&self.sv[s].tags)
    }

    /// The arrays of values of scenario `sc`, once they are up to date.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; the errors of
    /// [`Timer::update`].
    pub fn values(&mut self, sc: Scenario) -> Result<&Values, Diagnostic> {
        let s = self.ready_scenario(sc)?;
        Ok(&self.sv[s].vals)
    }

    /// Checks `sc` (one scenario, not [`Scenario::WORST`]) and brings its values up to date.
    fn ready_scenario(&mut self, sc: Scenario) -> Result<usize, Diagnostic> {
        self.assert_home();
        let s = self.one_scenario(sc)?;
        self.ensure_scenarios(&[s])?;
        Ok(usize::from(s))
    }

    /// The vertex of the pin or port with this flat name; the lowest vertex when several have
    /// it. The netlist source answers from its name maps of pins and ports, made on the first
    /// lookup and kept across edits (a name per pin is held from then on, for the life of the
    /// source; a resolution of the constraints that finds pins by literal name makes the same
    /// map). A caller that holds a database ID uses [`Timer::pin_vertex`] or
    /// [`Timer::port_vertex`], which make no map. Another source is scanned.
    #[must_use]
    pub fn vertex(&self, name: &str) -> Option<VertexId> {
        vertex_by_name(&*self.src, &self.graph, name)
    }

    /// The vertex of database pin `pin` of a leaf cell, by its ID: one array read, no name
    /// map. `None` when the source is not the netlist source
    /// or the pin is not a vertex of the graph.
    #[must_use]
    pub fn pin_vertex(&self, pin: craft_core::id::PinId) -> Option<VertexId> {
        let nl = self.src.as_netlist()?;
        let p = pin.raw();
        if p >= nl.pin_base() {
            return None;
        }
        self.graph.vertex(SrcPin(p)).map(VertexId)
    }

    /// The name of vertex `v`; empty for a spare slot.
    #[must_use]
    pub fn name(&self, v: VertexId) -> String {
        match self.graph.vertex_src[v.0 as usize] {
            NO_PIN => String::new(),
            p => self.src.names().pin(p),
        }
    }

    /// The wiring of every net of the Steiner wire model, as it times them: the tree, its RC
    /// tree without pin capacitances and the pins of the tree nodes, in net order, with the
    /// unit RC and the database units per micron. `None` when the timer has no wire model
    /// (`timing.wire = none`).
    ///
    /// # Errors
    /// `STN0001` for FLUTE tables that cannot be read; `TIM0401` for a pin without a location.
    pub fn net_parasitics(
        &self,
        placement: &dyn PlacementView,
    ) -> Result<Option<Parasitics>, Diagnostic> {
        let Some(ctx) = &self.wire_ctx else {
            return Ok(None);
        };
        let lut = Lut::load()?;
        let nets = parasitics(&self.wire_in(ctx, lut, Placed::of(placement)))?;
        Ok(Some(Parasitics {
            unit: ctx.unit,
            clock_unit: ctx.clock_unit.as_ref().ok().copied(),
            dbu_per_um: ctx.dbu_per_um,
            nets,
        }))
    }

    /// The networks of the global route that this timer times its nets with, by net in net order, when
    /// its wires are those of `timing.wire = table`; empty for other wires. [`Timer::net_parasitics`]
    /// gives the trees of these nets too, which the timer does not use.
    ///
    /// # Errors
    /// `STN0001` when the tables of the Steiner builder are damaged.
    pub fn route_networks(
        &self,
        placement: &dyn PlacementView,
    ) -> Result<Vec<(u32, Arc<craft_db::RcNet>)>, Diagnostic> {
        let Some(ctx) = &self.wire_ctx else {
            return Ok(Vec::new());
        };
        let lut = Lut::load()?;
        crate::prop::wire::route_networks(&self.wire_in(ctx, lut, Placed::of(placement)))
    }

    /// What the wire model of this timer reads, with the unit RCs `ctx` and the positions `at`.
    pub(crate) fn wire_in<'a>(
        &'a self,
        ctx: &'a WireCtx,
        lut: &'a Lut,
        at: Placed<'a>,
    ) -> WireIn<'a> {
        WireIn {
            graph: &self.graph,
            lib: &self.sv[self.cur].lib,
            clk: &self.clk,
            info: &self.info,
            res: &self.res,
            src: &*self.src,
            at,
            names: self.src.names(),
            ctx,
            lut,
            buffered: self.buffered.as_ref().zip(self.classes.as_ref()),
            stored: self.stored.as_deref(),
        }
    }

    /// The net of the graph (an index of [`Graph::nets`]) that design net `net` joins in the
    /// flat netlist, for a timer on the netlist of the database; `None` for another source, a
    /// dead net or a net outside the hierarchy below the top.
    #[must_use]
    pub fn graph_net(&self, net: craft_core::id::NetId) -> Option<u32> {
        self.src.as_netlist()?.flat_net_of(net)
    }

    /// The name of net `n`.
    #[must_use]
    pub fn net_name(&self, n: u32) -> String {
        self.src.names().net(self.graph.nets.name_id[n as usize])
    }

    /// The name of net `n` and its bit, if it is a bus bit (see
    /// [`crate::source::Names::net_bit`]).
    #[must_use]
    pub fn net_name_bit(&self, n: u32) -> (String, Option<i32>) {
        self.src
            .names()
            .net_bit(self.graph.nets.name_id[n as usize])
    }

    /// The kind of pin of vertex `v`.
    #[must_use]
    pub fn pin_kind(&self, v: VertexId) -> PinKind {
        self.info[v.0 as usize].kind
    }

    /// What vertex `v` is in the library: the kind of pin, the library cell of the cell it
    /// belongs to and its position in that cell. A spare slot has no cell.
    #[must_use]
    pub fn vertex_info(&self, v: VertexId) -> crate::prop::VInfo {
        self.info[v.0 as usize]
    }

    /// The location of the pin of vertex `v` in DBU at the positions of `placement`, if it has
    /// one. The timer keeps no position.
    #[must_use]
    pub fn location(
        &self,
        v: VertexId,
        placement: &dyn PlacementView,
    ) -> Option<craft_core::geom::Point> {
        self.src
            .location(self.graph.vertex_src[v.0 as usize], &Placed::of(placement))
    }

    pub(crate) fn slots(&self, v: VertexId) -> Range<usize> {
        self.slots_in(self.cur, v)
    }

    /// The tag slots of vertex `v` in scenario `s`.
    pub(crate) fn slots_in(&self, s: usize, v: VertexId) -> Range<usize> {
        self.sv[s].vals.slots(v.0 as usize)
    }

    /// The latest late arrival and the earliest late required time of vertex `v` by edge, over
    /// its tags: `-inf` and `+inf` for an edge with none. With one tag at the vertex their
    /// difference is its slack; with several it is a lower bound of it.
    pub(crate) fn late_times_of(&self, v: VertexId) -> ([f64; 2], [f64; 2]) {
        let mut arr = [f64::NEG_INFINITY; 2];
        let mut req = [f64::INFINITY; 2];
        for s in self.slots(v) {
            for rf in Rf::ALL {
                let a = self.sv[self.cur].vals.arrival[Values::time_ix(s, El::Late, rf)];
                let r = self.sv[self.cur].vals.required[Values::time_ix(s, El::Late, rf)];
                if a.is_finite() {
                    arr[rf.idx()] = arr[rf.idx()].max(a);
                }
                if r.is_finite() {
                    req[rf.idx()] = req[rf.idx()].min(r);
                }
            }
        }
        (arr, req)
    }

    pub(crate) fn slack_of(&self, v: VertexId, el: El) -> Option<[f64; 2]> {
        let mut best = [f64::INFINITY; 2];
        for s in self.slots(v) {
            for rf in Rf::ALL {
                let a = self.sv[self.cur].vals.arrival[Values::time_ix(s, el, rf)];
                let r = self.sv[self.cur].vals.required[Values::time_ix(s, el, rf)];
                if !(a.is_finite() && r.is_finite()) {
                    continue;
                }
                let slack = match el {
                    El::Late => r - a,
                    El::Early => a - r,
                };
                best[rf.idx()] = best[rf.idx()].min(slack);
            }
        }
        (best[0].is_finite() || best[1].is_finite()).then_some(best)
    }

    /// [`Timer::slack`] as the values are after [`Timer::bring_partial`]: no pass is run.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn slack_stored(
        &mut self,
        v: VertexId,
        sc: Scenario,
        el: El,
    ) -> Result<Option<[f64; 2]>, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| Ok(t.slack_of(v, el)))
    }

    /// [`Timer::arrival`] as the values are after [`Timer::bring_partial`]: no pass is run.
    ///
    /// # Errors
    /// As [`Timer::arrival`].
    pub fn arrival_stored(&mut self, v: VertexId, sc: Scenario) -> Result<PerTag, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| {
            if t.clk.is_member(v) {
                return Ok(t.clock_pin_arrival(v));
            }
            Ok(t.per_tag(v, &t.sv[t.cur].vals.arrival))
        })
    }

    /// [`Timer::required`] as the values are after [`Timer::bring_partial`]: no pass is run.
    ///
    /// # Errors
    /// As [`Timer::required`].
    pub fn required_stored(&mut self, v: VertexId, sc: Scenario) -> Result<PerTag, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| Ok(t.per_tag(v, &t.sv[t.cur].vals.required)))
    }

    /// The slack of vertex `v` for analysis kind `el` by edge: setup for late, hold for early.
    /// An edge with no constrained path has `INFINITY`; `None` when no edge has.
    ///
    /// With [`Scenario::WORST`]: the minimum over the scenarios whose checks include the side
    /// (setup scenarios for late, hold scenarios for early).
    ///
    /// # Errors
    /// `TIM0001` for a scenario the timer does not have; the errors of [`Timer::update_full`].
    pub fn slack(
        &mut self,
        v: VertexId,
        sc: Scenario,
        el: El,
    ) -> Result<Option<[f64; 2]>, Diagnostic> {
        let mut best: Option<[f64; 2]> = None;
        for s in self.scenario_list(sc, Some(el))? {
            let r = self.with_scenario(s, |t| {
                t.backward_to(v)?;
                Ok(t.slack_of(v, el))
            })?;
            best = match (best, r) {
                (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].min(b[1])]),
                (a, None) => a,
                (None, b) => b,
            };
        }
        Ok(best)
    }

    fn per_tag(&self, v: VertexId, array: &[f64]) -> PerTag {
        self.slots(v)
            .map(|s| {
                let mut a = [[f64::NAN; 2]; 2];
                for el in El::ALL {
                    for rf in Rf::ALL {
                        a[el.idx()][rf.idx()] = array[Values::time_ix(s, el, rf)];
                    }
                }
                (self.sv[self.cur].vals.tag_slots[s], a)
            })
            .collect()
    }

    /// The arrival times at `v` per tag, `[el][rf]`; NaN where there is none.
    ///
    /// The values of the scenario `sc`; [`Scenario::WORST`] is refused (a time has no minimum
    /// over scenarios).
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn arrival(&mut self, v: VertexId, sc: Scenario) -> Result<PerTag, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| {
            t.forward_to(v)?;
            if t.clk.is_member(v) {
                return Ok(t.clock_pin_arrival(v));
            }
            Ok(t.per_tag(v, &t.sv[t.cur].vals.arrival))
        })
    }

    /// The ideal arrival of the clocks at a pin of the clock network: edge time plus latency, per launch tag
    /// (the clock and the edge at its source), at the edge of the pin that the source edge makes.
    fn clock_pin_arrival(&self, v: VertexId) -> PerTag {
        let mut by_tag: BTreeMap<TagId, Arr> = BTreeMap::new();
        for &(_, clock, pol) in self.clk.reach_at(v) {
            for pin_edge in Rf::ALL {
                for el in El::ALL {
                    let (edge, at) = self.clocks().arrival(v, clock, pol, pin_edge, el);
                    let tag = Tag {
                        clock,
                        edge,
                        from: Origin::Internal,
                        exc: ExcState::NONE,
                        seeded: false,
                    };
                    if let Some(id) = self.sv[self.cur].tags.id_of(&tag) {
                        by_tag.entry(id).or_insert([[f64::NAN; 2]; 2])[el.idx()][pin_edge.idx()] =
                            at;
                    }
                }
            }
        }
        by_tag.into_iter().collect()
    }

    /// The required times at `v` per tag, `[el][rf]`; NaN where there is none.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn required(&mut self, v: VertexId, sc: Scenario) -> Result<PerTag, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| {
            t.backward_to(v)?;
            Ok(t.per_tag(v, &t.sv[t.cur].vals.required))
        })
    }

    /// The slew at `v`, `[el][rf]`; NaN where there is none.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn slew(&mut self, v: VertexId, sc: Scenario) -> Result<[[f64; 2]; 2], Diagnostic> {
        let sn = self.one_scenario(sc)?;
        self.with_scenario(sn, |t| {
            t.forward_to(v)?;
            let mut s = [[f64::NAN; 2]; 2];
            for el in El::ALL {
                for rf in Rf::ALL {
                    s[el.idx()][rf.idx()] =
                        t.sv[t.cur].vals.slew[Values::slew_ix(v.0 as usize, el, rf)];
                }
            }
            Ok(s)
        })
    }

    /// The stored slews of `v`, for parallel readers: per early/late and rise/fall, as
    /// [`Timer::slew`] gives them after [`Timer::forward_ready`], which the caller has run. They
    /// are those of scenario `sc`, read from its state alone.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have.
    pub fn slew_ready(&self, v: VertexId, sc: Scenario) -> Result<[[f64; 2]; 2], Diagnostic> {
        let sn = usize::from(self.one_scenario(sc)?);
        let mut s = [[f64::NAN; 2]; 2];
        for el in El::ALL {
            for rf in Rf::ALL {
                s[el.idx()][rf.idx()] =
                    self.sv[sn].vals.slew[Values::slew_ix(v.0 as usize, el, rf)];
            }
        }
        Ok(s)
    }

    /// The clock slew `[rf]` (the edge at the pin) of clock pin `v` for the analysis kind `el`,
    /// as the clock-to-output arcs and the check tables of scenario `sc` read it
    /// ([`crate::prop::clock::ClockView::clock_slew`]): the propagated slew, or the transition
    /// of the ideal clocks that reach the pin. [`Timer::slew_ready`] has 0 at an ideal pin. The
    /// forward pass is up to date, as for [`Timer::slew_ready`], which the caller has run.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have.
    pub fn clock_slew_ready(
        &self,
        v: VertexId,
        sc: Scenario,
        el: El,
    ) -> Result<[f64; 2], Diagnostic> {
        let sn = usize::from(self.one_scenario(sc)?);
        let env = self.env_of(sn);
        let cv = env.clocks();
        Ok(Rf::ALL.map(|rf| cv.clock_slew(v, el, rf).0))
    }

    /// The late slews of every vertex of scenario `sc` with those that no launch reaches
    /// (`Timer::slew_ready` gives NaN there): the slews of the design-rule check
    /// ([`crate::prop::untimed`]). A pin the timer has a slew at keeps it unless a source no
    /// launch reaches gives a larger one; the timer's own values do not change. The forward
    /// pass is up to date, as for [`Timer::slew_ready`], which the caller has run.
    ///
    /// Memory: 16 bytes per vertex, held by the caller as long as it reads them. The work runs
    /// in parallel by level (see the module of the slews).
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have.
    pub fn untimed_slews_ready(&self, sc: Scenario) -> Result<Untimed, Diagnostic> {
        let sn = usize::from(self.one_scenario(sc)?);
        Ok(untimed_slews(
            &self.env_of(sn),
            &self.sv[sn].vals,
            self.grain,
        ))
    }
}

/// The seeded endpoints as endpoints of their own kind ([`EndKind::Boundary`]), in vertex order:
/// a seeded vertex that is an endpoint already (an output port of a block timer) takes the kind,
/// and the other seeded vertices are added. Both lists are sorted by vertex, so one merge.
fn add_seeded_endpoints(endpoints: &mut Vec<Endpoint>, seeds: &crate::boundary::BoundarySeeds) {
    if seeds.end.is_empty() {
        return;
    }
    let old = std::mem::take(endpoints);
    let mut old = old.into_iter().peekable();
    let mut new = seeds.end.keys().copied().peekable();
    loop {
        let next = match (old.peek(), new.peek()) {
            (None, None) => break,
            (Some(e), Some(&v)) if e.vertex < v => old.next().unwrap_or_else(|| unreachable!()),
            (Some(e), Some(&v)) if e.vertex == v => {
                new.next();
                let mut e = old.next().unwrap_or_else(|| unreachable!());
                e.kind = EndKind::Boundary;
                e.check.clear();
                e
            }
            (Some(_), None) => old.next().unwrap_or_else(|| unreachable!()),
            (_, Some(&v)) => {
                new.next();
                Endpoint {
                    vertex: v,
                    kind: EndKind::Boundary,
                    check: Vec::new(),
                }
            }
        };
        endpoints.push(next);
    }
}

/// The endpoints of `graph`, in vertex order: the pins with a check arc in (flop, latch and
/// clock gate data pins) outside the clock network, and the output ports a net arc reaches.
pub(crate) fn endpoints_of(
    graph: &Graph,
    lib: &PackedLib,
    clk: &ClockNet,
    info: &[VInfo],
) -> Vec<Endpoint> {
    let is_check = |a: &ArcId| {
        !graph.arcs.disabled[a.0 as usize]
            && matches!(graph.arcs.kind[a.0 as usize], ArcKind::Check(_))
    };
    // The endpoint vertices in vertex order, found in parallel, then each record made in
    // parallel.
    let verts = craft_kernel::compact(info.len(), |v| {
        let vid = VertexId(u32::try_from(v).unwrap_or(NONE));
        if clk.is_member(vid) || !graph.is_live(vid.0) {
            return false;
        }
        graph.fanin.row(v).iter().any(is_check)
            || (matches!(info[v].kind, PinKind::OutPort | PinKind::InOutPort)
                && graph
                    .fanin
                    .row(v)
                    .iter()
                    .any(|a| matches!(graph.arcs.kind[a.0 as usize], ArcKind::Net(_))))
    });
    craft_kernel::map_range(verts.len(), |i| {
        let v = verts[i] as usize;
        let vid = VertexId(verts[i]);
        let check: Vec<ArcId> = graph
            .fanin
            .row(v)
            .iter()
            .copied()
            .filter(is_check)
            .collect();
        if check.is_empty() {
            return Endpoint {
                vertex: vid,
                kind: EndKind::Output,
                check,
            };
        }
        let kind = match info[v].cell {
            _ if check
                .iter()
                .all(|&a| crate::checks::flop::is_async_check(graph, lib, a)) =>
            {
                EndKind::AsyncPin
            }
            Some(c) if lib.cell(c).clock_gate => EndKind::IcgEnable,
            Some(c) if lib.cell(c).latch => EndKind::LatchD,
            _ => EndKind::FlopD,
        };
        Endpoint {
            vertex: vid,
            kind,
            check,
        }
    })
}

/// Whether each endpoint is timed: not reached only from constant nets (`tied`) and with a
/// capture clock, or an output port without an output delay that a maximum delay may end at.
pub(crate) fn constrained_of(
    graph: &Graph,
    clk: &ClockNet,
    out_delays: &BTreeMap<VertexId, Range<usize>>,
    res: &Resolved,
    endpoints: &[Endpoint],
    tied: &[bool],
) -> Vec<bool> {
    craft_kernel::map_range(endpoints.len(), |i| {
        constrained_at(
            graph,
            clk,
            out_delays,
            res,
            &endpoints[i],
            tied[endpoints[i].vertex.0 as usize],
        )
    })
}

/// The names of the first [`LISTED`] of the endpoints `eps` (indices), as a note lists them.
pub(crate) fn listed_endpoints(
    names: &dyn crate::source::Names,
    graph: &Graph,
    endpoints: &[Endpoint],
    eps: &[u32],
) -> Vec<String> {
    eps.iter()
        .take(LISTED)
        .map(|&i| {
            let v = endpoints[i as usize].vertex.0 as usize;
            format!("`{}`", names.pin(graph.vertex_src[v]))
        })
        .collect()
}

/// Whether endpoint `e` is timed ([`constrained_of`] for one endpoint).
pub(crate) fn constrained_at(
    graph: &Graph,
    clk: &ClockNet,
    out_delays: &BTreeMap<VertexId, Range<usize>>,
    res: &Resolved,
    e: &Endpoint,
    tied: bool,
) -> bool {
    !tied
        && (has_capture_clock(graph, clk, out_delays, e)
            || (e.kind == EndKind::Output
                && !out_delays.contains_key(&e.vertex)
                && res.exc_index.max_may_end(e.vertex)))
}

/// The ranges of `res.io_delays` of each port, by direction: the input delays and the output
/// delays. The delays of a port are next to each other, as the resolution sorts them.
pub(crate) fn io_delay_ranges(
    res: &Resolved,
) -> (
    BTreeMap<VertexId, Range<usize>>,
    BTreeMap<VertexId, Range<usize>>,
) {
    let mut ins: BTreeMap<VertexId, Range<usize>> = BTreeMap::new();
    let mut outs: BTreeMap<VertexId, Range<usize>> = BTreeMap::new();
    for (i, d) in res.io_delays.iter().enumerate() {
        let map = if d.dir == IoDir::Input {
            &mut ins
        } else {
            &mut outs
        };
        map.entry(d.port)
            .and_modify(|r| r.end = i + 1)
            .or_insert(i..i + 1);
    }
    (ins, outs)
}

/// The notes of a timer build that the resolution made, in order: those of the resolution
/// (`rd`), those of the trace of the clock network (`cd`) and the through-clock-pin notes of
/// the exceptions.
pub(crate) fn resolution_notes(
    rd: Vec<Diagnostic>,
    cd: Vec<Diagnostic>,
    res: &Resolved,
    clk: &ClockNet,
) -> Vec<Diagnostic> {
    let mut out = rd;
    out.extend(cd);
    out.extend(crate::cons::paths::through_clock_pins(res, clk));
    out
}

/// The note `TIM0501` of `count` endpoints with no capture clock, naming `first`, the listed
/// names. The build and the update of the values give it one text, from two sets: the build
/// from the endpoints that are neither constrained nor tied, the update from the output ports
/// with no output delay that a launch reaches.
pub(crate) fn loose_note(count: usize, first: &str) -> Diagnostic {
    Diagnostic::new(
        UNCONSTRAINED,
        format!("{count} endpoints have no capture clock and are not timed; first: {first}"),
    )
}

/// Adds the loads of the seeded endpoints to the loads of the nets.
pub(crate) fn add_seed_loads(loads: &mut [NetLoad], seeds: &crate::boundary::BoundarySeeds) {
    for (n, l) in &seeds.loads {
        for rf in Rf::ALL {
            loads[*n].pin[rf.idx()] += l.pin[rf.idx()];
        }
        for el in El::ALL {
            loads[*n].port[el.idx()] += l.port[el.idx()];
        }
    }
}

/// The load the sinks of net `n` put on it: the input capacitances of the sink pins by edge,
/// and the loads of the output ports by analysis kind, each summed in sink order.
pub(crate) fn net_load(
    graph: &Graph,
    lib: &PackedLib,
    res: &Resolved,
    info: &[VInfo],
    n: usize,
) -> NetLoad {
    sinks_load(
        lib,
        res,
        info,
        graph.nets.sinks.row(n).iter().copied(),
        None,
    )
}

/// The load of the sink vertices `sinks`, in that order, and then of one more input pin
/// `extra` (its capacitance by edge): as [`net_load`] for a net with those sinks.
pub(crate) fn sinks_load(
    lib: &PackedLib,
    res: &Resolved,
    info: &[VInfo],
    sinks: impl Iterator<Item = u32>,
    extra: Option<[f64; 2]>,
) -> NetLoad {
    let mut load = NetLoad::default();
    for s in sinks {
        let i = &info[s as usize];
        if let Some(c) = i.cell {
            for rf in Rf::ALL {
                load.pin[rf.idx()] += lib.pin_cap_ff(c, i.pin, rf);
            }
        } else if let Ok(k) = res.out_load.binary_search_by_key(&VertexId(s), |l| l.0) {
            for el in El::ALL {
                load.port[el.idx()] += res.out_load[k].1[el.idx()];
            }
        }
    }
    if let Some(cap) = extra {
        for rf in Rf::ALL {
            load.pin[rf.idx()] += cap[rf.idx()];
        }
    }
    load
}

/// The note of the counts of nets timed with stored parasitics and with the estimate.
fn parasitics_note(s: &crate::para::estimator::RcSummary) -> Diagnostic {
    Diagnostic::new(
        crate::codes::PARASITICS_USED,
        format!(
            "{} nets are timed with stored parasitics; estimated: {} not extracted, {} with a network that is not usable",
            s.extracted, s.not_extracted, s.unusable
        ),
    )
}

/// The counts of `nets` that have a wire: by the origin of the model `built` of each, a net
/// with a wire and no model (a net of the buffered-net model) counts as not extracted.
fn rc_summary(
    graph: &Graph,
    clk: &ClockNet,
    nets: &[u32],
    built: &[Option<(Arc<NetWire>, Vec<Fallback>)>],
) -> crate::para::estimator::RcSummary {
    let mut s = crate::para::estimator::RcSummary::default();
    for (&n, b) in nets.iter().zip(built) {
        match b {
            Some((nw, _)) => s.add(nw.rc),
            None if crate::prop::wire::wired(graph, clk, n) => s.not_extracted += 1,
            None => {}
        }
    }
    s
}

/// Whether a net of the clock network has a wire model made with the clock unit RC: one that is
/// not its stored network, in a timer whose tables do not serve the clock nets.
fn clock_net_estimated(
    w: &WireIn<'_>,
    nets: &[u32],
    built: &[Option<(Arc<NetWire>, Vec<Fallback>)>],
) -> bool {
    if w.ctx.table.as_deref().is_some_and(|t| t.applies(true)) {
        return false;
    }
    nets.iter().zip(built).any(|(&n, b)| {
        b.as_ref()
            .is_some_and(|(nw, _)| nw.rc != crate::para::RcState::Stored)
            && w.uses_clock_unit(w.graph.nets.driver[n as usize])
    })
}

/// The note of the nets the buffered-net model times: the count and the ten with the most sinks,
/// in net order (ties to the lower net).
fn buffered_note(
    bufnets: &BufTable,
    graph: &Graph,
    clk: &ClockNet,
    names: &dyn crate::source::Names,
) -> Diagnostic {
    let nets = bufnets.nets();
    if nets.is_empty() {
        let offered = craft_kernel::compact(graph.nets.driver.len(), |n| {
            crate::prop::wire::offered(graph, clk, u32::try_from(n).unwrap_or(u32::MAX))
        })
        .len();
        return Diagnostic::new(
            BUFFERED_NONE,
            format!(
                "no net is selected for the buffered-net model: of {offered} nets offered, none has a buffered delay below its delay as it is, and none breaks a limit of its driver as it is; the timing equals that of `timing.buffered off`"
            ),
        );
    }
    let mut largest = nets.clone();
    // In parallel: the selected nets grow with the design.
    craft_kernel::sort_by_key(&mut largest, |&n| {
        (std::cmp::Reverse(graph.nets.sinks.row(n as usize).len()), n)
    });
    largest.truncate(LISTED);
    largest.sort_unstable();
    let listed: Vec<String> = largest
        .iter()
        .map(|&n| {
            format!(
                "`{}` ({} sinks)",
                names.net(graph.nets.name_id[n as usize]),
                graph.nets.sinks.row(n as usize).len()
            )
        })
        .collect();
    let message = format!(
        "{} nets are timed with the buffered-net model; the largest: {}",
        nets.len(),
        listed.join(", ")
    );
    Diagnostic::new(BUFFERED_NETS, message)
}

/// The first [`LISTED`] names of `names`, joined.
fn first_names(names: &[String]) -> String {
    names
        .iter()
        .take(LISTED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ")
}

/// One `TIM0509` per kind of library check the timer does not do, naming the pins that have
/// one in vertex order: non-sequential setup and hold and minimum pulse width. These pins are
/// not endpoints and are never counted as passing.
fn checks_not_done(
    lib: &PackedLib,
    info: &[VInfo],
    graph: &Graph,
    names: &dyn crate::source::Names,
) -> Vec<Diagnostic> {
    use craft_db::library::ArcKind as K;
    let kinds: [(&str, &[K]); 2] = [
        (
            "non-sequential setup or hold",
            &[K::NonSeqSetupRising, K::NonSeqHoldRising],
        ),
        ("minimum pulse width", &[K::MinPulseWidth]),
    ];
    let mut out = Vec::new();
    for (what, ks) in kinds {
        // The pins in vertex order, found in parallel; only the listed ones get a name.
        let found = craft_kernel::compact(info.len(), |v| {
            let i = &info[v];
            i.cell.is_some_and(|c| {
                lib.arcs_of(c)
                    .iter()
                    .any(|r| r.to_pin == i.pin && ks.contains(&r.kind))
            })
        });
        let pins: Vec<String> = found
            .iter()
            .take(LISTED)
            .map(|&v| format!("`{}`", names.pin(graph.vertex_src[v as usize])))
            .collect();
        if !found.is_empty() {
            out.push(Diagnostic::new(
                CHECK_NOT_DONE,
                format!(
                    "{} pins have {what} checks, which the timer does not do; they \
                     are not checked; first: {}",
                    found.len(),
                    first_names(&pins)
                ),
            ));
        }
    }
    out
}

/// The error of a failed resolution: the first error, with every diagnostic of the resolution
/// (the case analysis and the rest, in the order of the constraints) kept as its related
/// diagnostics. A caller that reports all of them uses [`problems`].
fn problems_error(
    cons: &craft_db::constraints::Constraints,
    mut ds: Vec<Diagnostic>,
) -> Diagnostic {
    let rank = |d: &Diagnostic| match d.locations.first() {
        Some(craft_api::diag::Location::Span { file, start, .. }) => (
            cons.files
                .iter()
                .position(|f| f == file)
                .unwrap_or(usize::MAX),
            *start,
        ),
        _ => (usize::MAX, 0),
    };
    ds.sort_by_key(rank);
    first_error(&ds).with_related(&ds)
}

/// The diagnostics of a failed resolution other than the error that stands for it, in the
/// order of the constraints, and that error without them. A caller emits the first and returns
/// the second.
#[must_use]
pub fn problems(mut error: Diagnostic) -> (Vec<Diagnostic>, Diagnostic) {
    let list = error.take_related();
    let mut dropped = false;
    let others = list
        .into_iter()
        .filter(|d| {
            let same = !dropped && d.code() == error.code() && d.message == error.message;
            dropped |= same;
            !same
        })
        .collect();
    (others, error)
}

fn first_error(ds: &[Diagnostic]) -> Diagnostic {
    ds.iter()
        .find(|d| d.severity() == craft_api::diag::Severity::Error)
        .or_else(|| ds.first())
        .cloned()
        .unwrap_or_else(|| invariant("constraint resolution failed without a diagnostic"))
}

#[cfg(test)]
#[path = "timer_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "clock_tests.rs"]
mod clock_tests;

#[cfg(test)]
#[path = "clock_prop_tests.rs"]
mod clock_prop_tests;

#[cfg(test)]
#[path = "exc_tests.rs"]
mod exc_tests;
#[cfg(test)]
#[path = "reg_tests.rs"]
mod reg_tests;

#[cfg(test)]
#[path = "buffered_tests.rs"]
mod buffered_tests;

#[cfg(test)]
#[path = "drc_tests.rs"]
mod drc_tests;

#[cfg(test)]
#[path = "wave_model_tests.rs"]
pub(crate) mod wave_model_tests;

/// The vertex named `name` in `graph` as `src` names its pins and ports: the lookup of
/// [`Timer::vertex`], which the resolution of the latency annotations also runs at a build, when
/// there is no timer yet.
pub(crate) fn vertex_by_name(
    src: &dyn crate::source::TimingSource,
    graph: &Graph,
    name: &str,
) -> Option<VertexId> {
    let names = src.names();
    if src.as_netlist().is_some() {
        let objects = src.objects();
        let pattern = craft_text::glob::Pattern::parse(&crate::cons::escape(name));
        let mut best: Option<u32> = None;
        for k in [QueryKind::Pin, QueryKind::Port] {
            let mut budget = u64::MAX;
            for o in objects.find(k, &pattern, &mut budget).ok()? {
                let (ObjRef::Pin(p) | ObjRef::Port(p)) = o else {
                    continue;
                };
                // The bits of a vector port are also found by the name of the vector;
                // a vertex has one name, that of the bit.
                if let Some(v) = graph.vertex(p)
                    && names.pin(p) == name
                {
                    best = Some(best.map_or(v, |b| b.min(v)));
                }
            }
        }
        return best.map(VertexId);
    }
    graph
        .vertex_src
        .iter()
        .position(|&p| p != NO_PIN && names.pin(p) == name)
        .map(|v| VertexId(u32::try_from(v).unwrap_or(NONE)))
}

/// The latency annotations of the design a netlist source times; none for another source.
pub(crate) fn annot_table(
    src: &dyn crate::source::TimingSource,
) -> crate::annot::LatencyAnnotations {
    src.as_netlist()
        .and_then(|nl| {
            nl.design()
                .ext::<crate::annot::LatencyAnnotations>(&crate::annot::LATENCY_ANNOTATIONS)
                .cloned()
        })
        .unwrap_or_default()
}
