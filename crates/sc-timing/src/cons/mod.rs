//! Resolution of the stored constraints: clocks, I/O delays, loads, drives, latencies and
//! uncertainties, against the names of a timing source and the vertices of its graph.
//!
//! The constraint model (`craft_db::constraints`) keeps commands in file order with unresolved
//! queries. [`resolve`] walks them in that order, so a clock must be defined before a command
//! that names it. All values come out in ps and fF.
//!
//! - `units`: the time and capacitance units of each file.
//! - `query`: object queries and bare names.
//! - `io`: I/O delays, loads, driving cells and input transitions.
//! - `paths`: the timing exceptions (false paths, multicycle paths, maximum delays) and their
//!   index for the propagation.
//! - `clocks`: the clock network, a pass after [`resolve`].
//!
//! `all_registers` with a clock filter reads the clock network, which is traced from the
//! clocks of the whole file: [`resolve`] walks the commands once, and when a command needs the
//! network it traces the clocks and walks the commands again. See the design page
//! `constraint-resolution`.

use craft_api::diag::{Diagnostic, Severity};
use craft_api::live::Live;
use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::constraints::{
    Cmd, Constraint, Constraints, EarlyLate, IoDir, MinMax, ObjSpec, PathClass, RiseFall,
    SenseKind, SetupHold,
};

use crate::codes::{
    CLOCK_NO_WAVEFORM, CLOCK_TWICE, CONSTRAINT_UNRESOLVED, DECLARED_MISSING_DROPPED,
    DECLARED_MISSING_DROPPED_NO_TIMING, DECLARED_MISSING_DROPS, DECLARED_MISSING_POINTS,
    DECLARED_MISSING_SOURCES, GATING_CHECK_NONE, GROUPS_ALLOW_PATHS, GROUPS_SINGLE, INVARIANT,
    OPTIONS_CONTRADICT,
};
use crate::delay::PackedLib;
use crate::graph::Graph;
use crate::source::{GraphInput, Names, ObjRef, ObjectIndex, PinKind, SrcPinRec};
use crate::types::{ClockId, El, Rf, VertexId};

mod case;
pub mod clocks;
mod drc;
pub(crate) mod fault;
mod ideal;
mod io;
pub mod latency;
pub mod log;
pub mod named;
mod nets;
pub mod paths;
mod query;
mod rel;
mod sources;
pub mod topo;
mod touch;
pub(crate) use query::escape;
#[cfg(test)]
mod tests;
mod units;

use clocks::ClockNet;
use drc::LimitCmd;
pub use drc::{DrcClass, DrcLimit, DrcScope};
pub use ideal::IdealSource;
pub use latency::{AnnotRow, LatencyIndex};
pub use log::{QueryLog, SpecCounts};
pub use nets::{InputNets, LookupNets};
pub use paths::{ExcIndex, ExcKind, Exception, PointSet, UNCLOCKED};
use query::{Obj, Want};
pub use query::{PinPatterns, pin_patterns};
pub use sources::{
    ClockSourceDef, ClockSourceIssue, ClockSources, HierSource, IssueKind, clock_sources,
    clock_sources_are_ports, lookup_budget,
};
pub use touch::{Touch, TouchRec};

/// Glob steps one resolution may spend in all, besides the allowance per vertex. A step is a few
/// nanoseconds, so this bounds a resolution to a few seconds; it is a limit on hostile
/// patterns, not a default of the model.
pub const LOOKUP_STEPS: u64 = 1 << 30;

/// The glob steps a resolution may spend more for each vertex of the graph: a pattern that
/// starts with a wildcard is matched against every name of the design, so what a pattern costs
/// grows with the design. About 40 such patterns per walk over the design, which has 3 walks.
pub const LOOKUP_STEPS_PER_VERTEX: u64 = 2048;

/// How a generated clock derives from its master (BC09 section 7.3, pp. 190 to 200).
///
/// The period and the edges of the clock are made from the master by the clock network pass
/// ([`clocks::trace`]), which also finds the master when the command names none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenSpec {
    /// The `-source` pins: where the master clock is read.
    pub source: Vec<VertexId>,
    /// The clocks of `-master_clock`, sorted; empty when the command names none, and then
    /// every clock defined before this one is a candidate.
    pub candidates: Vec<ClockId>,
    /// The master clock: the one candidate that reaches the source pins, which the clock
    /// network pass sets.
    pub master: Option<ClockId>,
    /// The division factor.
    pub divide_by: Option<u32>,
    /// The multiplication factor.
    pub multiply_by: Option<u32>,
    /// The edges of the master clock that make the edges of this clock.
    pub edges: Option<Vec<u32>>,
    /// The clock is inverted.
    pub invert: bool,
    /// The kind of the master edge that makes the rising and the falling edge of this clock
    /// (`Rf` index): the source latency of the master is that of this edge. Set with the edges.
    pub master_edge: [Rf; 2],
    /// Where the command is, for the diagnostics of the clock network pass.
    pub at: craft_api::diag::Location,
}

/// A clock of the constraints.
#[derive(Clone, Debug, PartialEq)]
pub struct Clock {
    /// The name.
    pub name: String,
    /// The period in ps.
    pub period: f64,
    /// The edge times in ps within the period: rise, fall, and so on.
    pub edges: Vec<f64>,
    /// The vertices the clock is defined on; empty for a virtual clock. For a generated clock,
    /// the pins of the clock (its targets), not its `-source` pins.
    pub sources: Vec<VertexId>,
    /// The derivation of a generated clock. Its period and edges are NaN and empty until the
    /// clock network pass makes them.
    pub generated: Option<GenSpec>,
    /// The period and the edges held exactly, for a generated clock; `None` for a clock of
    /// `create_clock`, whose values count in whole femtoseconds.
    pub exact: Option<Exact>,
}

/// The period and the edges of a clock held exactly, as counts of `1 / den` femtoseconds: a
/// `-multiply_by` factor that does not divide the period of the master stays exact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exact {
    /// The fraction of a femtosecond that the counts are in.
    pub den: u64,
    /// The period.
    pub period: i128,
    /// The edge times, as `Clock::edges`.
    pub edges: Vec<i128>,
}

/// An input or output delay of one port, for one clock edge and one analysis kind.
#[derive(Clone, Debug, PartialEq)]
pub struct IoDelay {
    /// Input or output.
    pub dir: IoDir,
    /// The port.
    pub port: VertexId,
    /// The reference clock.
    pub clock: ClockId,
    /// The delay is relative to the falling edge of the clock.
    pub clock_fall: bool,
    /// Early (minimum) or late (maximum).
    pub el: El,
    /// The edge of the data at the port.
    pub rf: Rf,
    /// The delay in ps.
    pub value: f64,
    /// The delay already includes the source latency of the clock.
    pub source_included: bool,
    /// The delay already includes the network latency of the clock.
    pub network_included: bool,
    /// The delay is relative to the arrival of the clock at this pin.
    pub ref_pin: Option<VertexId>,
}

/// The slew at an input port, in ps.
#[derive(Clone, Debug, PartialEq)]
pub struct PortSlew {
    /// The port.
    pub port: VertexId,
    /// The edge at the port.
    pub rf: Rf,
    /// Early (minimum) or late (maximum).
    pub el: El,
    /// The slew in ps.
    pub value: f64,
}

/// A driving cell of an input port: the arc `from_pin` to `to_pin` of `cell` drives the port.
#[derive(Clone, Debug, PartialEq)]
pub struct PortDrive {
    /// The port.
    pub port: VertexId,
    /// The edge at the port (the output edge of the arc).
    pub rf: Rf,
    /// Early (minimum) or late (maximum).
    pub el: El,
    /// The library cell.
    pub cell: LibCellId,
    /// The pin index of the input of the arc in the cell.
    pub from_pin: u16,
    /// The pin index of the output of the arc in the cell.
    pub to_pin: u16,
    /// The slew in ps at `from_pin` for a rising and a falling input edge (`Rf` index).
    pub in_slew: [f64; 2],
}

/// What a latency or an uncertainty is set on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A clock.
    Clock(ClockId),
    /// A pin or port.
    Pin(VertexId),
}

/// A clock latency in ps.
#[derive(Clone, Debug, PartialEq)]
pub struct Latency {
    /// What the latency is on.
    pub target: Target,
    /// The clock that the latency is restricted to (`-clock`).
    pub clock: Option<ClockId>,
    /// A source latency; otherwise a network latency.
    pub source: bool,
    /// The edge.
    pub rf: Rf,
    /// Early or late.
    pub el: El,
    /// The latency in ps.
    pub value: f64,
}

/// A clock uncertainty on a clock or a pin, in ps.
#[derive(Clone, Debug, PartialEq)]
pub struct UncertaintySimple {
    /// What it is on.
    pub target: Target,
    /// The check.
    pub sh: SetupHold,
    /// The uncertainty in ps.
    pub value: f64,
}

/// An inter-clock uncertainty in ps.
#[derive(Clone, Debug, PartialEq)]
pub struct UncertaintyPair {
    /// The launch clock.
    pub from: ClockId,
    /// The edge of the launch clock.
    pub from_edge: RiseFall,
    /// The capture clock.
    pub to: ClockId,
    /// The edge of the capture clock.
    pub to_edge: RiseFall,
    /// The check.
    pub sh: SetupHold,
    /// The uncertainty in ps.
    pub value: f64,
}

/// All clock uncertainties, in command order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Uncertainty {
    /// Uncertainties on one clock or pin.
    pub simple: Vec<UncertaintySimple>,
    /// Uncertainties between two clocks.
    pub pairs: Vec<UncertaintyPair>,
}

/// One `set_clock_groups`: no path between clocks of two different groups is timed, whatever
/// the kind of the command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockGroups {
    /// The groups, each a sorted list of clocks; at least two.
    pub groups: Vec<Vec<ClockId>>,
}

/// One `set_sense` at a pin: what happens to the clocks that reach it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SenseRec {
    /// The pin.
    pub vertex: VertexId,
    /// What the command does there.
    pub kind: SenseKind,
    /// The clocks it applies to, sorted; empty for every clock.
    pub clocks: Vec<ClockId>,
}

/// The constraints resolved against a design, in ps and fF.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    /// The clocks, in command order: `ClockId(i)` is `clocks[i]`.
    pub clocks: Vec<Clock>,
    /// The source vertices of the clocks with the clock on each.
    pub clock_sources: Vec<(VertexId, ClockId)>,
    /// The I/O delays, ordered by direction, port, early/late, rise/fall, clock and clock edge.
    pub io_delays: Vec<IoDelay>,
    /// The slew of every input port that no driving cell sets, ordered by port.
    pub port_slew: Vec<PortSlew>,
    /// The driving cells of input ports, ordered by port.
    pub port_drive: Vec<PortDrive>,
    /// The `[min, max]` load in fF of every output port, ordered by port. It is added to the
    /// pin capacitance of the net; ports only.
    pub out_load: Vec<(VertexId, [f64; 2])>,
    /// The capacitance by edge, in fF, that the seeded cut input pins of a top with cut blocks
    /// put on their nets, ordered by vertex: set by the timer after the resolution, only when a
    /// wire model reads the seeds (`boundary::Seeding::Blocks` with a placed Steiner wire), and
    /// no part of the stored constraints. It is added to the pin capacitance of the pin.
    pub seed_cap: Vec<(VertexId, [f64; 2])>,
    /// The clock uncertainties.
    pub uncertainty: Uncertainty,
    /// The clock latencies.
    pub latency: Vec<Latency>,
    /// The lookup of the network latencies by pin: the rows of `latency` and the latency
    /// annotations. Not a table of the constraints: no comparison of two resolutions reads it.
    pub lat_index: LatencyIndex,
    /// The latency of a clock at ports from `Cmd::SetIoLatency`, in ps, by clock, in clock
    /// order; at most one per clock.
    pub io_latency: Vec<(ClockId, f64)>,
    /// The transition of the ideal clocks from `set_clock_transition`, in ps, `[el][rf]` with
    /// `rf` the edge at the clock pin; a clock with no command is not listed (it has 0). Sorted
    /// by clock, at most one row per clock; a later command overwrites the sides it names.
    pub clock_transition: Vec<(ClockId, [[f64; 2]; 2])>,
    /// The objects of `set_propagated_clock`, clocks and pins, in command order.
    pub propagated: Vec<Target>,
    /// The clock groups, in command order.
    pub groups: Vec<ClockGroups>,
    /// The sources of the ideal networks, in command order.
    pub ideal: Vec<IdealSource>,
    /// The design-rule limits, in command order.
    pub drc: Vec<DrcLimit>,
    /// The `set_sense` of clocks, in command order.
    pub sense: Vec<SenseRec>,
    /// The `set_dont_touch` commands, one record per object, in command order.
    pub dont_touch: Vec<TouchRec>,
    /// The timing exceptions, one per command and check, in command order.
    pub exceptions: Vec<Exception>,
    /// The exceptions as the propagation reads them.
    pub exc_index: ExcIndex,
}

/// The state of one resolution.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of one pass"
)]
pub(crate) struct Cx<'a> {
    cons: &'a Constraints,
    /// The source, through the view that writes down what the resolution reads of it: the
    /// resolution reads the netlist nowhere else.
    src: &'a log::Recording<'a>,
    /// The graph; read only through [`Cx::g`].
    graph: &'a Graph,
    /// The net facts the lookup reads: the graph's, or those of an input on its own.
    nets: &'a dyn LookupNets,
    lib: &'a PackedLib,
    libs: Option<&'a LibSet>,
    /// The cells that are registers, found on the first filter that reads it.
    seq_cells: Option<std::collections::BTreeSet<u32>>,
    /// A filter ran out of the glob steps.
    budget_over: bool,
    budget: u64,
    diags: Vec<Diagnostic>,
    clocks: Vec<Clock>,
    units: units::Units,
    io: io::IoState,
    /// The number of exception commands so far: the order of the next.
    exc_order: u32,
    /// The clock network of the clocks of the whole file, once a first walk found a command
    /// that reads it.
    net: Option<&'a ClockNet>,
    /// A command read the clock network and there is none yet: the walk is void.
    restart: bool,
    /// The command being resolved defines a clock: its name.
    defining: Option<&'static str>,
    /// Only the commands that define clocks are resolved.
    only_clocks: bool,
    /// Only `set_case_analysis` is resolved, into `case`.
    only_case: bool,
    /// The values of `set_case_analysis`, vertex and value.
    case: Vec<(VertexId, bool)>,
    /// The name of the design the last `current_design NAME` gave: a bare name that equals it
    /// is the design in a design-rule command.
    design: Option<String>,
    /// The rows of the flow that declare objects missing: the path-aware pattern and the reason.
    known: Vec<(craft_text::glob::Pattern, String)>,
    /// An unresolved object of the current query or spec matched a row of the flow.
    declared: bool,
    /// The patterns of the current query or spec whose every match was a kept hierarchy pin
    /// driven by a constant (`TIM0242`): they find nothing and are no error.
    const_left: Vec<String>,
    /// The objects of the current command that a row declared missing: the name and the row.
    hit_rows: Vec<(String, String)>,
    /// A list of the current command lost all its objects to the rows of the flow: the
    /// command is not applied. The text names the list.
    dropped: Option<String>,
    /// The hierarchy pins found so far; `Obj::Hier` indexes it.
    hiers: Vec<query::HierRec>,
    /// The place in `hiers` of each hierarchy pin, by name and net.
    hier_ix: std::collections::BTreeMap<(String, u32), u32>,
    /// What a hierarchy pin stands for in the list being resolved.
    hier_use: query::HierUse,
    /// The object specifications evaluated so far in this walk, to replay an equal one.
    specs: query::SpecMemo,
    /// The hierarchy pins the lookup of the definition being recorded crossed, with their
    /// far-side sinks (`clock_sources`).
    hier_seen: Vec<sources::HierSource>,
    /// For `clock_sources`, the diagnostics of `diags` that name a query: (index in `diags`, the
    /// text of the query, the kind of object it asks for).
    issue_src: Vec<(usize, Option<String>, Option<crate::source::QueryKind>)>,
    /// Set by `clock_sources`: the definitions of clocks are recorded as objects, and no clock
    /// is made.
    defs: Option<Vec<sources::ClockSourceDef>>,
}

impl<'a> Cx<'a> {
    /// The graph of the resolution. The walk of `clock_sources` has none (an empty one stands
    /// in), so a read on its path is a bug: it trips here in a debug build.
    pub(super) fn g(&self) -> &'a Graph {
        debug_assert!(
            self.defs.is_none(),
            "the recording of clock definitions reads no graph"
        );
        self.graph
    }
}

/// What [`resolve`] needs to trace the clock network when a command reads it.
#[derive(Clone, Copy)]
pub struct ClockCx<'a> {
    /// The names of the pins of the source.
    pub names: &'a dyn Names,
    /// The kind of the pin of every vertex of the graph ([`pin_kinds`]).
    pub kinds: &'a [PinKind],
    /// The flat source the graph was built from, which `-of_objects` and `-filter` read.
    /// Without it such a query is `TIM0227`.
    pub topo: Option<&'a GraphInput>,
}

/// The pin record of every vertex of `g`, which `input` was made into, in vertex order;
/// `None` for a spare slot.
#[must_use]
pub fn pin_recs<'a>(input: &'a GraphInput, g: &Graph) -> Vec<Option<&'a SrcPinRec>> {
    // The pins of an input are in strictly ascending order of ID.
    g.vertex_src
        .iter()
        .map(|p| {
            input
                .pins
                .binary_search_by_key(&p.0, |r| r.id.0)
                .ok()
                .map(|i| &input.pins[i])
        })
        .collect()
}

/// The kind of the pin of every vertex of `g`, which `input` was made into; an input pin of
/// no cell for a spare slot.
#[must_use]
pub fn pin_kinds(input: &GraphInput, g: &Graph) -> Vec<PinKind> {
    pin_recs(input, g)
        .into_iter()
        .map(|r| r.map_or(crate::timer::SPARE_INFO.kind, |r| r.kind))
        .collect()
}

/// The edges a `-rise`/`-fall` selection stands for.
pub(crate) fn rfs(rf: RiseFall) -> &'static [Rf] {
    match rf {
        RiseFall::Both => &Rf::ALL,
        RiseFall::Rise => &[Rf::Rise],
        RiseFall::Fall => &[Rf::Fall],
    }
}

/// The analysis kinds a `-min`/`-max` selection stands for.
pub(crate) fn els(mm: MinMax) -> &'static [El] {
    match mm {
        MinMax::Both => &El::ALL,
        MinMax::Min => &[El::Early],
        MinMax::Max => &[El::Late],
    }
}

/// The checks a `-setup`/`-hold` selection stands for, each once.
fn checks_of(sh: SetupHold) -> Vec<SetupHold> {
    match sh {
        SetupHold::Both => vec![SetupHold::Setup, SetupHold::Hold],
        one => vec![one],
    }
}

fn els_of(el: EarlyLate) -> &'static [El] {
    match el {
        EarlyLate::Both => &El::ALL,
        EarlyLate::Early => &[El::Early],
        EarlyLate::Late => &[El::Late],
    }
}

/// Whether a command that is not applied for want of objects can only make the timing more
/// pessimistic, so that a flow may declare its objects missing and the command goes. The reason
/// for each kind:
///
/// - a false path: without it more paths are timed;
/// - a multicycle path with `-hold` alone: the hold check keeps its default, which is the
///   stricter one for a hold multicycle; a setup multicycle (or one for both) is not on the
///   list, since its `-hold` companion alone would be optimistic for hold;
/// - `set_case_analysis`: without the constant more paths are timed;
/// - `set_sense`: a stop or a polarity that is not applied gives the clock more paths and both
///   polarities;
/// - the clock gating check disable: the timer makes no gating checks, so it changes nothing;
/// - `set_clock_groups`: without it paths between the clocks are timed.
///
/// Not on the list: a maximum or minimum delay (without it a limit is not checked, which
/// loosens), `set_ideal_network` (on a propagated clock the network is not one-sided), and
/// a clock, a delay, a latency, an uncertainty, a load, a drive, a design-rule limit and a
/// propagated clock (each makes the timing optimistic or leaves a clock undefined).
fn pessimistic_to_drop(c: &Cmd) -> bool {
    match c {
        Cmd::SetMulticyclePath { sh, .. } => *sh == Some(SetupHold::Hold),
        other => matches!(
            other,
            Cmd::SetFalsePath { .. }
                | Cmd::SetCaseAnalysis { .. }
                | Cmd::SetSense { .. }
                | Cmd::SetDisableClockGatingCheck { .. }
                | Cmd::SetClockGroups { .. }
        ),
    }
}

/// Whether a command that is not applied for want of objects changes no timing result, so that a
/// flow may declare its objects missing and the command goes. Only `set_dont_touch`: it marks
/// cells and nets for the optimisation and sets no clock, delay, exception or limit, so nothing
/// that a timer reports differs without it, and an object that does not exist cannot be changed
/// by it. This is not the pessimism rule of [`pessimistic_to_drop`]: dropping such a command
/// makes no path more or less timed.
fn no_timing_effect_to_drop(c: &Cmd) -> bool {
    matches!(c, Cmd::SetDontTouch { .. })
}

/// What a walk over the commands reads.
#[derive(Clone, Copy)]
struct Env<'a> {
    cons: &'a Constraints,
    /// The source and, for `-of_objects` and `-filter`, its connectivity.
    src: &'a log::Recording<'a>,
    g: &'a Graph,
    nets: &'a dyn LookupNets,
    lib: &'a PackedLib,
    libs: Option<&'a LibSet>,
}

/// A resolver over `e` that has walked no command.
fn make_cx<'a>(
    e: Env<'a>,
    net: Option<&'a ClockNet>,
    only_clocks: bool,
    only_case: bool,
    diags: Vec<Diagnostic>,
    units: units::Units,
) -> Cx<'a> {
    Cx {
        cons: e.cons,
        src: e.src,
        graph: e.g,
        nets: e.nets,
        lib: e.lib,
        libs: e.libs,
        seq_cells: None,
        budget_over: false,
        budget: lookup_budget(e.g.vertices()),
        diags,
        clocks: Vec::new(),
        units,
        io: io::IoState::default(),
        exc_order: 0,
        net,
        restart: false,
        defining: None,
        only_clocks,
        only_case,
        case: Vec::new(),
        design: None,
        known: e
            .cons
            .cmds
            .iter()
            .filter_map(|k| match &k.cmd {
                Cmd::KnownMissing { pattern, reason } => Some((
                    craft_text::glob::Pattern::parse_path(pattern),
                    reason.clone(),
                )),
                _ => None,
            })
            .collect(),
        declared: false,
        const_left: Vec::new(),
        hit_rows: Vec::new(),
        dropped: None,
        hiers: Vec::new(),
        hier_ix: std::collections::BTreeMap::new(),
        hier_use: query::HierUse::Net,
        specs: query::SpecMemo::default(),
        defs: None,
        hier_seen: Vec::new(),
        issue_src: Vec::new(),
    }
}

/// One walk over the commands in file order, with the clock network `net` if there is one.
fn walk<'a>(
    e: Env<'a>,
    net: Option<&'a ClockNet>,
    only_clocks: bool,
    only_case: bool,
) -> (Cx<'a>, Resolved) {
    let mut diags = Vec::new();
    let units = units::Units::scan(e.cons, &mut diags);
    if only_case {
        // `resolve` reports the units.
        diags.clear();
    }
    let mut cx = make_cx(e, net, only_clocks, only_case, diags, units);
    let mut r = Resolved::default();
    for k in &e.cons.cmds {
        cx.command(k, &mut r);
        cx.after_command(k);
        if cx.restart {
            break;
        }
    }
    (cx, r)
}

/// The vertices `set_case_analysis` gives a value, in command order, and the diagnostics of
/// finding them.
pub type CaseSeeds = (Vec<(VertexId, bool)>, Vec<Diagnostic>);

/// The values `set_case_analysis` gives to ports and pins, as vertices in command order, with
/// the diagnostics of finding them (`TIM0201`, `TIM0202`, `TIM0204`). Run before [`resolve`],
/// which skips the command: the values change the graph (`constants::propagate`), and
/// the resolution reads the graph.
///
/// # Errors
/// All diagnostics, when at least one is an error.
pub fn case_analysis(
    cons: &Constraints,
    src: &dyn ObjectIndex,
    g: &Graph,
    lib: &PackedLib,
    libs: Option<&LibSet>,
    topo: Option<&GraphInput>,
) -> Result<CaseSeeds, Vec<Diagnostic>> {
    let rec = log::Recording::new(src, topo);
    let env = Env {
        cons,
        src: &rec,
        g,
        nets: g,
        lib,
        libs,
    };
    let (cx, _) = walk(env, None, false, true);
    if cx.diags.iter().any(|d| d.severity() == Severity::Error) {
        Err(cx.diags)
    } else {
        Ok((cx.case, cx.diags))
    }
}

/// Resolves the stored constraints.
///
/// `src` names the objects, `g` is the graph of the same source (its vertices are the values of
/// [`VertexId`]), `lib` the packed library and `libs` the library set it was packed from; the
/// set gives the units of a file without `set_units` and the cells of driving cells. `clk` is
/// what the clock network pass needs. All diagnostics come back with `Ok`, notes among them;
/// with an error in any command the result is `Err` with every diagnostic, so one run reports
/// every problem.
///
/// The commands are walked in file order. A command that reads the clock network
/// (`all_registers` with a clock filter) ends that walk: the clocks of the whole file are made
/// and traced ([`clocks::trace`]), and the commands are walked again with the network, so the
/// registers of a clock are those of the whole file whatever the place of the query.
///
/// # Errors
/// All diagnostics, when at least one is an error: `TIM0107`, `TIM0201`, `TIM0202`, `TIM0204`,
/// `TIM0205`, `TIM0211` to `TIM0223`, `TIM0251`, `TIM0253` and `TIM0283`.
pub fn resolve(
    cons: &Constraints,
    src: &dyn ObjectIndex,
    g: &Graph,
    lib: &PackedLib,
    libs: Option<&LibSet>,
    clk: ClockCx<'_>,
) -> Result<(Resolved, Vec<Diagnostic>), Vec<Diagnostic>> {
    resolve_logged(cons, src, g, lib, libs, clk).map(|(r, d, _)| (r, d))
}

/// [`resolve`], and the log of the lookups it made ([`QueryLog`]), which tells a later
/// topology edit whether the result still holds. The log also holds the lookups of
/// `set_case_analysis` ([`case_analysis`]), which `resolve` skips.
///
/// # Errors
/// As [`resolve`].
pub fn resolve_logged(
    cons: &Constraints,
    src: &dyn ObjectIndex,
    g: &Graph,
    lib: &PackedLib,
    libs: Option<&LibSet>,
    clk: ClockCx<'_>,
) -> Result<(Resolved, Vec<Diagnostic>, QueryLog), Vec<Diagnostic>> {
    resolve_logged_in(cons, src, g, lib, libs, clk, &Live::none()).map(|(r, d, l, _)| (r, d, l))
}

/// [`resolve_logged`] with the phases of the resolution on `live` (`Live::phase`): `topo` (the
/// connectivity of the recording), `walk` (the commands: a pass for the case analysis and the
/// full walk, and for a clock filter the walk of the clocks alone and a second full one),
/// `specs` inside it (one call for each object specification of a command, so its call count
/// is the number of specifications), `clock_trace` (the network a clock filter reads),
/// `assemble` (the rest of the result) and `exceptions` (the index).
///
/// # Errors
/// As [`resolve`].
pub fn resolve_logged_in(
    cons: &Constraints,
    src: &dyn ObjectIndex,
    g: &Graph,
    lib: &PackedLib,
    libs: Option<&LibSet>,
    clk: ClockCx<'_>,
    live: &Live,
) -> Result<(Resolved, Vec<Diagnostic>, QueryLog, log::SpecCounts), Vec<Diagnostic>> {
    let topo = live.phase("topo");
    let rec = log::Recording::new(src, clk.topo);
    drop(topo);
    let env = Env {
        cons,
        src: &rec,
        g,
        nets: g,
        lib,
        libs,
    };
    // The lookups of `set_case_analysis` go into the log too: a new pin a pattern of it
    // matches, or a removed one it named, changes the constants. Its values and diagnostics
    // come from `case_analysis`.
    let walking = live.phase("walk");
    let _ = walk(env, None, false, true);
    let (mut cx, mut r) = walk(env, None, false, false);
    drop(walking);
    let net;
    if cx.restart {
        // The clocks alone give the network; their diagnostics come again in the full walk.
        let walking = live.phase("walk");
        let (mut only, mut rc) = walk(env, None, true, false);
        only.finish_clocks(&mut rc);
        drop(walking);
        let tracing = live.phase("clock_trace");
        net = clocks::trace(g, lib, &mut rc, clk.names, clk.kinds).0;
        drop(tracing);
        let walking = live.phase("walk");
        (cx, r) = walk(env, Some(&net), false, false);
        drop(walking);
    }
    let assemble = live.phase("assemble");
    cx.port_defaults();
    cx.take_io(&mut r);
    cx.finish_clocks(&mut r);
    r.reindex_latency();
    cx.diags.extend(paths::from_clock_ports(&r, src, g));
    let from = paths::unclocked_ports(&r, src, g);
    drop(assemble);
    let exceptions = live.phase("exceptions");
    r.exc_index = ExcIndex::build(&r.exceptions, g.vertices(), r.clocks.len());
    r.exc_index.set_unclocked(from);
    drop(exceptions);
    let failed = cx.diags.iter().any(|d| d.severity() == Severity::Error);
    let diags = cx.diags;
    if failed {
        Err(diags)
    } else {
        let specs = rec.take_specs();
        Ok((r, diags, rec.take_log(), specs))
    }
}

impl Resolved {
    /// The name of the first table of `self` that differs from that of `other`, in the order
    /// of the fields. `None` when they are equal.
    #[must_use]
    pub fn first_difference(&self, other: &Resolved) -> Option<&'static str> {
        if let Some(t) = self.first_table_difference(other) {
            return Some(t);
        }
        macro_rules! tables {
            ($($f:ident),*) => {
                $(if self.$f != other.$f { return Some(stringify!($f)); })*
            };
        }
        tables!(drc, dont_touch, exceptions, exc_index);
        None
    }

    /// The name of the first of the clock, port and constraint tables (`clocks` to `sense`, not
    /// the design-rule limits and not the exceptions) of `self` that differs from that of
    /// `other`, in the order of the fields.
    #[must_use]
    pub fn first_table_difference(&self, other: &Resolved) -> Option<&'static str> {
        self.table_differences(other).first().copied()
    }
}

/// The tables that [`Resolved::table_differences`] compares and their names, made from one list.
macro_rules! compared_tables {
    ($($f:ident),*) => {
        /// The names of the tables [`Resolved::table_differences`] compares, in the order of
        /// the fields.
        pub const TABLES: &[&str] = &[$(stringify!($f)),*];

        impl Resolved {
            /// The names of all the tables [`Resolved::first_table_difference`] looks at that
            /// differ, in the order of the fields.
            #[must_use]
            pub fn table_differences(&self, other: &Resolved) -> Vec<&'static str> {
                let mut out = Vec::new();
                $(if self.$f != other.$f { out.push(stringify!($f)); })*
                out
            }
        }
    };
}

compared_tables!(
    clocks,
    clock_sources,
    io_delays,
    port_slew,
    port_drive,
    out_load,
    uncertainty,
    latency,
    io_latency,
    clock_transition,
    propagated,
    groups,
    ideal,
    sense
);

/// The names of the port tables among those of [`Resolved::table_differences`].
pub const PORT_TABLES: [&str; 4] = ["io_delays", "port_slew", "port_drive", "out_load"];

impl Cx<'_> {
    fn loc_of(&self, k: &Constraint) -> craft_api::diag::Location {
        units::span(self.cons, k.file, k.at)
    }

    /// Moves the clocks to `r` with the vertex of each source.
    fn finish_clocks(&mut self, r: &mut Resolved) {
        r.clock_sources = self
            .clocks
            .iter()
            .enumerate()
            .flat_map(|(i, c)| {
                c.sources
                    .iter()
                    .map(move |&v| (v, ClockId(u32::try_from(i).unwrap_or(u32::MAX))))
            })
            .collect();
        r.clocks = std::mem::take(&mut self.clocks);
    }

    #[allow(clippy::too_many_lines, reason = "one arm per command")]
    fn command(&mut self, k: &Constraint, r: &mut Resolved) {
        if self.only_case && !matches!(k.cmd, Cmd::SetCaseAnalysis { .. }) {
            return;
        }
        if self.only_clocks
            && !matches!(
                k.cmd,
                Cmd::CreateClock { .. } | Cmd::CreateGeneratedClock { .. }
            )
        {
            return;
        }
        match &k.cmd {
            Cmd::CurrentDesign { name } => self.design = Some(name.clone()),
            Cmd::SetUnits { .. } | Cmd::KnownMissing { .. } => {}
            Cmd::CreateClock {
                name,
                period,
                waveform,
                sources,
                add,
            } => {
                self.defining = Some("create_clock");
                self.create_clock(
                    k,
                    name.as_deref(),
                    *period,
                    waveform.as_deref(),
                    sources,
                    *add,
                );
                self.defining = None;
            }
            Cmd::CreateGeneratedClock {
                name,
                source,
                master,
                divide_by,
                multiply_by,
                edges,
                invert,
                add,
                targets,
            } => {
                self.defining = Some("create_generated_clock");
                self.generated_clock(
                    k,
                    name.as_deref(),
                    source,
                    master.as_ref(),
                    GenSpec {
                        source: Vec::new(),
                        candidates: Vec::new(),
                        master: None,
                        divide_by: *divide_by,
                        multiply_by: *multiply_by,
                        edges: edges.clone(),
                        invert: *invert,
                        master_edge: [Rf::Rise, Rf::Fall],
                        at: self.loc_of(k),
                    },
                    targets,
                    *add,
                );
                self.defining = None;
            }
            Cmd::SetClockGroups {
                groups,
                allow_paths,
                ..
            } => self.clock_groups(k, r, groups, *allow_paths),
            Cmd::SetFalsePath { sh, rf, path } => self.exception(
                k,
                r,
                &paths::ExcCmd {
                    name: "set_false_path",
                    kind: paths::CmdKind::False,
                    checks: checks_of(*sh),
                    reference: None,
                    rf: *rf,
                    path,
                },
            ),
            Cmd::SetMulticyclePath {
                multiplier,
                sh,
                rf,
                reference,
                path,
            } => {
                if sh.is_none() {
                    self.mcp_default_note(k);
                }
                self.exception(
                    k,
                    r,
                    &paths::ExcCmd {
                        name: "set_multicycle_path",
                        kind: paths::CmdKind::Multicycle(*multiplier),
                        checks: checks_of(sh.unwrap_or(SetupHold::Setup)),
                        reference: *reference,
                        rf: *rf,
                        path,
                    },
                );
            }
            Cmd::SetMaxDelay { value, rf, path } => {
                let Some(ps) = self.ps(*value, k.file, k.at) else {
                    return;
                };
                self.exception(
                    k,
                    r,
                    &paths::ExcCmd {
                        name: "set_max_delay",
                        kind: paths::CmdKind::MaxDelay(ps),
                        checks: vec![SetupHold::Setup],
                        reference: None,
                        rf: *rf,
                        path,
                    },
                );
            }
            Cmd::SetClockLatency {
                value,
                source,
                rf,
                mm,
                el,
                clocks,
                objects,
            } => self.latency(k, r, *value, *source, *rf, *mm, *el, clocks, objects),
            Cmd::SetClockUncertainty {
                value,
                sh,
                from,
                to,
                objects,
            } => self.uncertainty(k, r, *value, *sh, from.as_ref(), to.as_ref(), objects),
            Cmd::SetIoDelay {
                dir,
                value,
                clock,
                clock_fall,
                add_delay,
                source_latency_included,
                network_latency_included,
                reference_pin,
                rf,
                mm,
                ports,
            } => self.io_delay(
                k,
                *dir,
                *value,
                clock.as_ref(),
                *clock_fall,
                *add_delay,
                &io::IoLatencyOpts {
                    source_included: *source_latency_included,
                    network_included: *network_latency_included,
                    reference_pin: reference_pin.as_ref(),
                },
                *rf,
                *mm,
                ports,
            ),
            Cmd::SetIoLatency { value, clock } => self.io_latency(k, r, *value, clock),
            Cmd::SetClockTransition {
                value,
                rf,
                mm,
                clocks,
            } => self.clock_transition(k, r, *value, *rf, *mm, clocks),
            Cmd::SetLoad {
                value,
                mm,
                kind,
                objects,
            } => self.set_load(k, *value, *mm, *kind, objects),
            Cmd::SetDrivingCell {
                lib_cell,
                library,
                pin,
                from_pin,
                rf,
                mm,
                input_transition_rise,
                input_transition_fall,
                ports,
            } => self.driving_cell(
                k,
                &io::DrivingCell {
                    lib_cell,
                    library: library.as_deref(),
                    pin: pin.as_deref(),
                    from_pin: from_pin.as_deref(),
                },
                *rf,
                *mm,
                *input_transition_rise,
                *input_transition_fall,
                ports,
            ),
            Cmd::SetInputTransition {
                value,
                rf,
                mm,
                ports,
            } => self.input_transition(k, *value, *rf, *mm, ports),
            Cmd::SetIdealNetwork {
                no_propagate,
                objects,
            } => self.ideal_network(k, r, *no_propagate, objects),
            Cmd::SetPropagatedClock { objects } => self.propagated_clock(k, r, objects),
            Cmd::SetDontTouch { value, objects } => self.dont_touch(k, r, *value, objects),
            // Applied before the walk, by `case_analysis`: it changes the graph.
            Cmd::SetCaseAnalysis { value, objects } => {
                if self.only_case {
                    self.case_seeds(k, *value, objects);
                }
            }
            Cmd::SetMaxTransition {
                value,
                rf,
                path,
                objects,
            } => self.drc_limit(
                k,
                r,
                LimitCmd {
                    class: DrcClass::Transition,
                    value: *value,
                    rf: *rf,
                    path: *path,
                },
                objects,
            ),
            Cmd::SetMaxCapacitance {
                value,
                path,
                objects,
            } => self.drc_limit(
                k,
                r,
                LimitCmd {
                    class: DrcClass::Capacitance,
                    value: *value,
                    rf: RiseFall::Both,
                    path: *path,
                },
                objects,
            ),
            Cmd::SetSense {
                kind,
                path,
                clocks,
                clock_leaf,
                pins,
            } => self.sense(k, r, *kind, *path, clocks, *clock_leaf, pins),
            Cmd::SetDisableClockGatingCheck { objects } => self.disable_gating_check(k, objects),
            Cmd::SetLoadOf {
                lib_pin,
                mm,
                kind,
                objects,
            } => self.set_load_of(k, lib_pin, *mm, *kind, objects),
            Cmd::SetMaxFanout { value, objects } => self.drc_limit(
                k,
                r,
                LimitCmd {
                    class: DrcClass::Fanout,
                    value: *value,
                    rf: RiseFall::Both,
                    path: PathClass::Both,
                },
                objects,
            ),
        }
    }

    /// What the rows of the flow took out of the command `k`: an error when the command is
    /// dropped and dropping it does not make the timing more pessimistic, a warning when a
    /// clock lost some of its sources.
    fn after_command(&mut self, k: &Constraint) {
        let rows = std::mem::take(&mut self.hit_rows);
        let dropped = self.dropped.take();
        if rows.is_empty() {
            return;
        }
        let named = |rows: &[(String, String)]| {
            rows.iter()
                .map(|(n, r)| format!("`{n}` by the row `{r}`"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let clock = matches!(
            k.cmd,
            Cmd::CreateClock { .. } | Cmd::CreateGeneratedClock { .. }
        );
        if let Some(what) = dropped {
            // A list of the command lost all its objects: the whole command goes, never the
            // list alone (an exception without its `-through` would cover every path).
            if pessimistic_to_drop(&k.cmd) {
                self.diags.push(
                    Diagnostic::new(
                        DECLARED_MISSING_DROPPED,
                        format!(
                            "{what}: every object is declared missing ({}), so the command is \
                             not applied; without it more paths are timed",
                            named(&rows)
                        ),
                    )
                    .at(self.loc_of(k)),
                );
            } else if no_timing_effect_to_drop(&k.cmd) {
                self.diags.push(
                    Diagnostic::new(
                        DECLARED_MISSING_DROPPED_NO_TIMING,
                        format!(
                            "{what}: every object is declared missing ({}), so the command is \
                             not applied; it changes no timing",
                            named(&rows)
                        ),
                    )
                    .at(self.loc_of(k)),
                );
            } else {
                self.diags.push(
                    Diagnostic::new(
                        DECLARED_MISSING_DROPS,
                        format!(
                            "{what}: every object is declared missing ({}), so the command \
                             would not be applied; dropping it makes the timing optimistic or \
                             leaves a clock undefined",
                            named(&rows)
                        ),
                    )
                    .at(self.loc_of(k)),
                );
            }
        } else if clock {
            self.diags.push(
                Diagnostic::new(
                    DECLARED_MISSING_SOURCES,
                    format!(
                        "the clock is defined without some of its sources, which the flow \
                         declares missing: {}",
                        named(&rows)
                    ),
                )
                .at(self.loc_of(k)),
            );
        } else {
            // Every list keeps an object, so the command is narrower than the file says.
            self.diags.push(
                Diagnostic::new(
                    DECLARED_MISSING_POINTS,
                    format!(
                        "the command is applied without some of the objects of its lists, \
                         which the flow declares missing: {}",
                        named(&rows)
                    ),
                )
                .at(self.loc_of(k)),
            );
        }
    }

    /// The number of errors given so far.
    fn error_count(&self) -> usize {
        self.diags
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .count()
    }

    /// A command the reader stores and the timer does not resolve.
    pub(super) fn unresolved(&mut self, k: &Constraint, what: &str) {
        self.diags.push(
            Diagnostic::new(
                CONSTRAINT_UNRESOLVED,
                format!("{what} is stored but the timer does not resolve it"),
            )
            .at(self.loc_of(k)),
        );
    }

    /// The vertex of a port or pin object.
    fn vertex_of(&mut self, o: Obj, k: &Constraint) -> Option<VertexId> {
        let Obj::Src(ObjRef::Port(p) | ObjRef::Pin(p)) = o else {
            return None;
        };
        let Some(v) = self.g().vertex(p) else {
            let name = self.src.name(ObjRef::Pin(p));
            self.diags.push(
                Diagnostic::new(
                    INVARIANT,
                    format!("pin `{name}` has no vertex in the graph"),
                )
                .at(self.loc_of(k)),
            );
            return None;
        };
        Some(VertexId(v))
    }

    /// `set_sense` on clocks: stop the clock at the pins, or give it a polarity there.
    #[allow(clippy::too_many_arguments, reason = "the fields of one command")]
    fn sense(
        &mut self,
        k: &Constraint,
        r: &mut Resolved,
        kind: SenseKind,
        path: PathClass,
        clocks: &[ObjSpec],
        clock_leaf: bool,
        pins: &[ObjSpec],
    ) {
        if path == PathClass::Data {
            self.unresolved(k, "`set_sense -type data`");
            return;
        }
        if clock_leaf {
            self.unresolved(k, "`set_sense -clock_leaf`");
            return;
        }
        let pins = self.object_list(
            pins,
            k.file,
            "set_sense pin list",
            &[&[Want::Pin, Want::Port]],
        );
        let ids = if clocks.is_empty() {
            Some(Vec::new())
        } else {
            self.object_list(clocks, k.file, "set_sense clock list", &[&[Want::Clock]])
                .map(|v| {
                    v.into_iter()
                        .filter_map(|o| match o {
                            Obj::Clock(c) => Some(c),
                            _ => None,
                        })
                        .collect()
                })
        };
        let (Some(pins), Some(ids)) = (pins, ids) else {
            return;
        };
        for o in pins {
            if let Some(vertex) = self.vertex_of(o, k) {
                r.sense.push(SenseRec {
                    vertex,
                    kind,
                    clocks: ids.clone(),
                });
            }
        }
    }

    /// `set_disable_clock_gating_check`: the objects must be there; the timer makes no gating
    /// checks, so there is nothing to disable.
    fn disable_gating_check(&mut self, k: &Constraint, objects: &[ObjSpec]) {
        let Some(found) = self.object_list(
            objects,
            k.file,
            "set_disable_clock_gating_check object list",
            &[&[Want::Cell], &[Want::Pin]],
        ) else {
            return;
        };
        self.diags.push(
            Diagnostic::new(
                GATING_CHECK_NONE,
                format!(
                    "set_disable_clock_gating_check names {} objects; the timer makes no \
                     clock gating checks, so it changes nothing",
                    found.len()
                ),
            )
            .at(self.loc_of(k)),
        );
    }

    /// `set_propagated_clock`: the clocks, ports and pins whose clocks are propagated.
    fn propagated_clock(&mut self, k: &Constraint, r: &mut Resolved, objects: &[ObjSpec]) {
        let Some(targets) = self.object_list(
            objects,
            k.file,
            "set_propagated_clock object list",
            &[&[Want::Clock, Want::Port, Want::Pin]],
        ) else {
            return;
        };
        for t in targets {
            if let Some(target) = self.target_of(t, k) {
                r.propagated.push(target);
            }
        }
    }

    /// The target of a latency or an uncertainty: a clock, or the vertex of a pin or port.
    fn target_of(&mut self, o: Obj, k: &Constraint) -> Option<Target> {
        match o {
            Obj::Clock(c) => Some(Target::Clock(c)),
            Obj::Src(_) | Obj::Hier(_) => self.vertex_of(o, k).map(Target::Pin),
            Obj::Design => None,
        }
    }

    fn create_clock(
        &mut self,
        k: &Constraint,
        name: Option<&str>,
        period: f64,
        waveform: Option<&[f64]>,
        sources: &[ObjSpec],
        add: bool,
    ) {
        if self.defs.is_some() {
            let objs = self.definition_objects(sources, k.file, "create_clock source list");
            self.record_definition(k, name, objs, false);
            return;
        }
        let period_ps = self.ps(period, k.file, k.at);
        let objs = self.definition_objects(sources, k.file, "create_clock source list");
        let (Some(period_ps), Some(objs)) = (period_ps, objs) else {
            return;
        };
        let Some(verts) = self.vertices_of(&objs, k) else {
            return;
        };
        let Some(name) = self.new_clock_name(k, name, &objs, &verts, add) else {
            return;
        };
        let edges = if let Some(w) = waveform {
            let mut edges = Vec::with_capacity(w.len());
            for &t in w {
                let Some(ps) = self.ps(t, k.file, k.at) else {
                    return;
                };
                edges.push(ps);
            }
            edges
        } else {
            self.diags.push(
                Diagnostic::new(
                    CLOCK_NO_WAVEFORM,
                    format!(
                        "clock `{name}` has no `-waveform`; it rises at 0 and falls at half its \
                         period"
                    ),
                )
                .at(self.loc_of(k)),
            );
            vec![0.0, period_ps / 2.0]
        };
        self.clocks.push(Clock {
            name,
            period: period_ps,
            edges,
            sources: verts,
            generated: None,
            exact: None,
        });
    }

    /// The objects a clock definition is on: the ports and pins of `specs`, a hierarchy pin as
    /// the sinks of its net across its border. `None` after a diagnostic; no object for a clock
    /// that has no source.
    fn definition_objects(&mut self, specs: &[ObjSpec], file: u32, what: &str) -> Option<Vec<Obj>> {
        if specs.is_empty() {
            return Some(Vec::new());
        }
        self.hier_use = query::HierUse::Sinks;
        let objs = self.object_list(specs, file, what, &[&[Want::Port, Want::Pin]]);
        self.hier_use = query::HierUse::Net;
        objs
    }

    /// The name of a clock that has `name`, or the name of its first object. `None` after a
    /// diagnostic when it has neither.
    fn clock_name_of(
        &mut self,
        k: &Constraint,
        name: Option<&str>,
        objs: &[Obj],
    ) -> Option<String> {
        match (name, objs.first()) {
            (Some(n), _) => Some(n.to_owned()),
            (None, Some(Obj::Src(first))) => Some(self.src.name(*first)),
            (None, _) => {
                self.diags.push(
                    Diagnostic::new(INVARIANT, "a clock has neither a name nor a source")
                        .at(self.loc_of(k)),
                );
                None
            }
        }
    }

    /// The name of a new clock on `verts` (the vertices of `objs`): `name`, or the name of the
    /// first object. `TIM0214` when the name is taken or, without `add`, a source has a clock.
    fn new_clock_name(
        &mut self,
        k: &Constraint,
        name: Option<&str>,
        objs: &[Obj],
        verts: &[VertexId],
        add: bool,
    ) -> Option<String> {
        let name = self.clock_name_of(k, name, objs)?;
        if let Some(i) = self.clocks.iter().position(|c| c.name == name) {
            self.diags.push(
                Diagnostic::new(
                    CLOCK_TWICE,
                    format!(
                        "clock `{name}` is already defined (clock {i} of the file order); the \
                         timer does not replace a clock, so remove one of the two commands or \
                         read them in two modes"
                    ),
                )
                .at(self.loc_of(k)),
            );
            return None;
        }
        if !add
            && let Some(c) = self
                .clocks
                .iter()
                .find(|c| c.sources.iter().any(|s| verts.contains(s)))
        {
            let other = c.name.clone();
            self.diags.push(
                Diagnostic::new(
                    CLOCK_TWICE,
                    format!(
                        "clock `{name}` is on a source that clock `{other}` is on, and has no \
                         `-add`"
                    ),
                )
                .at(self.loc_of(k)),
            );
            return None;
        }
        Some(name)
    }

    /// The vertices of port and pin objects; `None` after a `TIM0001`.
    fn vertices_of(&mut self, objs: &[Obj], k: &Constraint) -> Option<Vec<VertexId>> {
        let mut verts = Vec::with_capacity(objs.len());
        for &o in objs {
            verts.push(self.vertex_of(o, k)?);
        }
        Some(verts)
    }

    /// A `create_generated_clock`: the clock with its pins and its derivation. The period and
    /// the edges are made by the clock network pass, which reads the master at the source pin
    /// (BC09 section 7.3, p. 190) and so needs the clocks before it traced.
    #[allow(clippy::too_many_arguments, reason = "the fields of one command")]
    fn generated_clock(
        &mut self,
        k: &Constraint,
        name: Option<&str>,
        source: &[ObjSpec],
        master: Option<&ObjSpec>,
        mut spec: GenSpec,
        targets: &[ObjSpec],
        add: bool,
    ) {
        if self.defs.is_some() {
            // Only the targets: the pins of `-source` and the master are not clock sources.
            let objs =
                self.definition_objects(targets, k.file, "create_generated_clock source list");
            self.record_definition(k, name, objs, true);
            return;
        }
        let src = self.object_list(
            source,
            k.file,
            "create_generated_clock -source",
            &[&[Want::Port, Want::Pin]],
        );
        let candidates = match master {
            None => Some(Vec::new()),
            Some(m) => self
                .object_list(
                    std::slice::from_ref(m),
                    k.file,
                    "create_generated_clock -master_clock",
                    &[&[Want::Clock]],
                )
                .map(|v| {
                    v.into_iter()
                        .filter_map(|o| match o {
                            Obj::Clock(c) => Some(c),
                            Obj::Src(_) | Obj::Hier(_) | Obj::Design => None,
                        })
                        .collect()
                }),
        };
        let objs = self.definition_objects(targets, k.file, "create_generated_clock source list");
        let (Some(src), Some(candidates), Some(objs)) = (src, candidates, objs) else {
            return;
        };
        let (Some(src), Some(verts)) = (self.vertices_of(&src, k), self.vertices_of(&objs, k))
        else {
            return;
        };
        let Some(name) = self.new_clock_name(k, name, &objs, &verts, add) else {
            return;
        };
        spec.source = src;
        spec.candidates = candidates;
        self.clocks.push(Clock {
            name,
            period: f64::NAN,
            edges: Vec::new(),
            sources: verts,
            generated: Some(spec),
            exact: None,
        });
    }

    /// A `set_clock_groups`. `-allow_paths` is `TIM0273` and a single group `TIM0272`.
    fn clock_groups(
        &mut self,
        k: &Constraint,
        r: &mut Resolved,
        groups: &[Vec<ObjSpec>],
        allow_paths: bool,
    ) {
        if allow_paths {
            self.diags.push(
                Diagnostic::new(
                    GROUPS_ALLOW_PATHS,
                    "`set_clock_groups -allow_paths` is not supported: the timing spec gives \
                     clocks in different groups no paths",
                )
                .at(self.loc_of(k)),
            );
            return;
        }
        if groups.len() < 2 {
            self.diags.push(
                Diagnostic::new(
                    GROUPS_SINGLE,
                    format!(
                        "`set_clock_groups` has {} group; the timer reads two or more groups, \
                         between which no path is timed, and has no source for one",
                        groups.len()
                    ),
                )
                .at(self.loc_of(k)),
            );
            return;
        }
        let mut out = Vec::with_capacity(groups.len());
        let mut ok = true;
        for g in groups {
            match self.object_list(g, k.file, "set_clock_groups -group", &[&[Want::Clock]]) {
                Some(v) => out.push(
                    v.into_iter()
                        .filter_map(|o| match o {
                            Obj::Clock(c) => Some(c),
                            Obj::Src(_) | Obj::Hier(_) | Obj::Design => None,
                        })
                        .collect(),
                ),
                None => ok = false,
            }
        }
        if ok {
            r.groups.push(ClockGroups { groups: out });
        }
    }

    /// The analysis kinds of `-min`/`-max` and `-early`/`-late` together.
    fn el_set(&mut self, k: &Constraint, cmd: &str, mm: MinMax, el: EarlyLate) -> Option<Vec<El>> {
        let both: Vec<El> = els(mm)
            .iter()
            .copied()
            .filter(|e| els_of(el).contains(e))
            .collect();
        if both.is_empty() {
            self.diags.push(
                Diagnostic::new(
                    OPTIONS_CONTRADICT,
                    format!("{cmd}: the minimum or maximum option and the early or late option have no analysis kind in common"),
                )
                .at(self.loc_of(k)),
            );
            return None;
        }
        Some(both)
    }

    #[allow(clippy::too_many_arguments, reason = "the fields of one command")]
    fn latency(
        &mut self,
        k: &Constraint,
        r: &mut Resolved,
        value: f64,
        source: bool,
        rf: RiseFall,
        mm: MinMax,
        el: EarlyLate,
        clocks: &[ObjSpec],
        objects: &[ObjSpec],
    ) {
        let ps = self.ps(value, k.file, k.at);
        let kinds = self.el_set(k, "set_clock_latency", mm, el);
        let filter = if clocks.is_empty() {
            Some(vec![None])
        } else {
            self.object_list(
                clocks,
                k.file,
                "set_clock_latency -clock",
                &[&[Want::Clock]],
            )
            .map(|v| {
                v.into_iter()
                    .map(|o| match o {
                        Obj::Clock(c) => Some(c),
                        Obj::Src(_) | Obj::Hier(_) | Obj::Design => None,
                    })
                    .collect()
            })
        };
        let targets = self.object_list(
            objects,
            k.file,
            "set_clock_latency object list",
            &[&[Want::Clock, Want::Port, Want::Pin]],
        );
        let (Some(ps), Some(kinds), Some(filter), Some(targets)) = (ps, kinds, filter, targets)
        else {
            return;
        };
        for t in targets {
            let Some(target) = self.target_of(t, k) else {
                return;
            };
            for &clock in &filter {
                for &rf in rfs(rf) {
                    for &el in &kinds {
                        r.latency.push(Latency {
                            target,
                            clock,
                            source,
                            rf,
                            el,
                            value: ps,
                        });
                    }
                }
            }
        }
    }

    /// `Cmd::SetIoLatency`: the latency of the clock at ports; a later one for the same clock
    /// replaces the earlier one.
    fn io_latency(&mut self, k: &Constraint, r: &mut Resolved, value: f64, clock: &ObjSpec) {
        let ps = self.ps(value, k.file, k.at);
        let clocks = self.object_list(
            std::slice::from_ref(clock),
            k.file,
            "the I/O latency clock",
            &[&[Want::Clock]],
        );
        let (Some(ps), Some(clocks)) = (ps, clocks) else {
            return;
        };
        for c in clocks {
            let Obj::Clock(c) = c else { continue };
            r.io_latency.retain(|&(x, _)| x != c);
            r.io_latency.push((c, ps));
        }
        r.io_latency.sort_by_key(|&(c, _)| c);
    }

    /// `Cmd::SetClockTransition`: the transition of the ideal clocks named, for the edges and
    /// sides the command selects; a later command overwrites those and keeps the others.
    fn clock_transition(
        &mut self,
        k: &Constraint,
        r: &mut Resolved,
        value: f64,
        rf: RiseFall,
        mm: MinMax,
        clocks: &[ObjSpec],
    ) {
        let ps = self.ps(value, k.file, k.at);
        let list = self.object_list(clocks, k.file, "set_clock_transition", &[&[Want::Clock]]);
        let (Some(ps), Some(list)) = (ps, list) else {
            return;
        };
        for c in list {
            let Obj::Clock(c) = c else { continue };
            let at = match r.clock_transition.binary_search_by_key(&c, |&(x, _)| x) {
                Ok(i) => i,
                Err(i) => {
                    r.clock_transition.insert(i, (c, [[0.0; 2]; 2]));
                    i
                }
            };
            for &el in els(mm) {
                for &rf in rfs(rf) {
                    r.clock_transition[at].1[el.idx()][rf.idx()] = ps;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments, reason = "the fields of one command")]
    fn uncertainty(
        &mut self,
        k: &Constraint,
        r: &mut Resolved,
        value: f64,
        sh: SetupHold,
        from: Option<&craft_db::constraints::ClockSel>,
        to: Option<&craft_db::constraints::ClockSel>,
        objects: &[ObjSpec],
    ) {
        let Some(ps) = self.ps(value, k.file, k.at) else {
            return;
        };
        if let (Some(from), Some(to)) = (from, to) {
            let launch = self.object_list(
                &from.clocks,
                k.file,
                "set_clock_uncertainty -from",
                &[&[Want::Clock]],
            );
            let capture = self.object_list(
                &to.clocks,
                k.file,
                "set_clock_uncertainty -to",
                &[&[Want::Clock]],
            );
            let (Some(launch), Some(capture)) = (launch, capture) else {
                return;
            };
            for lc in &launch {
                for cc in &capture {
                    let (Obj::Clock(lc), Obj::Clock(cc)) = (*lc, *cc) else {
                        continue;
                    };
                    r.uncertainty.pairs.push(UncertaintyPair {
                        from: lc,
                        from_edge: from.edge,
                        to: cc,
                        to_edge: to.edge,
                        sh,
                        value: ps,
                    });
                }
            }
            return;
        }
        let Some(targets) = self.object_list(
            objects,
            k.file,
            "set_clock_uncertainty object list",
            &[&[Want::Clock, Want::Port, Want::Pin]],
        ) else {
            return;
        };
        for t in targets {
            let Some(target) = self.target_of(t, k) else {
                return;
            };
            r.uncertainty.simple.push(UncertaintySimple {
                target,
                sh,
                value: ps,
            });
        }
    }
}
