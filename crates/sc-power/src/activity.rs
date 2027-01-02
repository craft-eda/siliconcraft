//! The activity of every net: a transition density and a signal probability.
//!
//! The method, stated in the report of a power run:
//!
//! - A **primary input** without a user value has the knob values `power.input_activity`
//!   (transitions per cycle of the fastest clock, turned into a density by its period) and
//!   `power.input_duty`.
//! - A **clock** source toggles twice per period of its clock, with the duty of its waveform
//!   (0.5, with a note, when the waveform gives none). Buffers, inverters and gates between
//!   the source and the clock pins follow from their functions, like any other net.
//! - A **combinational output** has the probability and the transition density of its Liberty
//!   function over the activities of its input nets, for independent inputs (see [`crate::prob`]).
//! - A **register output** is not propagated through the flop as if it were combinational. With
//!   `a = P(next = 1 | q = 0)` and `b = P(next = 0 | q = 1)`, from its next-state function with
//!   its own state fixed, the state is a two-state chain under independence between captures:
//!   its probability is `p = a / (a + b)` and it changes at a capture with the probability
//!   `2ab / (a + b)` (Ghosh et al. 1992 give the probability that the next state differs from
//!   the present state, `P(ns xor ps)`, for state lines that are independent; the system of
//!   state probabilities `P = F(P)` is Monteiro and Devadas 1994, and Tsui, Pedram and Despain
//!   1994, as summarised by Najm, Goel and Hajj 1995; for one register it is solved here in
//!   closed form). A plain D flop has `p = P(D)` and `2p(1-p)`; an enable flop `e * 2p(1-p)`
//!   with `e` the probability of its enable. The density is the change probability times the
//!   capture rate (half the toggle rate of its clock net). A data input that reads
//!   the register itself (a hold multiplexer, the inverter of a toggle flop) is looked through
//!   up to four levels of cells, then one, then none (`LOOK_THROUGH` in the rules: the deepest
//!   table of at most 12 variables that holds; four levels cover a hold multiplexer behind a
//!   gate or two, and a deeper loop is left to the sweeps). A register that never changes takes `power.input_duty` and
//!   density 0 and counts as a default.
//!   Our own bound, for every register: its density is at most `d_in + P(self-toggle) *
//!   f_capture`, with `d_in` the density of the next-state function over its non-state inputs
//!   and `P(self-toggle)` the probability of an input assignment that makes the register toggle
//!   by itself: every change of the output that no input change causes needs such an assignment
//!   at that capture or the one before. It is `d_in` for a register that cannot toggle by
//!   itself, and no bound for a toggle flop. The default
//!   input activity is not independent from cycle to cycle, so the closed form alone would
//!   overestimate slow data.
//! - A **latch** passes the density of its data while open and catches up with the data of
//!   the closed phase at each opening: `d = min(d_in P(G) + changes * d_G / 2, d_in + P(self-
//!   toggle) * d_G / 2)` (our own rule; no published latch rule).
//! - An **integrated clock gate** toggles its output with its clock while the enable is 1: the
//!   clock density times the probability of the enable or of the test enable, for a gate that
//!   latches the enable (`latch_*`); the Boolean difference of the AND (or of the OR with the
//!   inverted enable for falling-edge registers) for a latch-free gate (`none_*`). The test
//!   enable counts, so a test enable that takes the input default (0.5) keeps the gated clock
//!   running at least half the time: a note counts the gates.
//! - A net with a **user** activity has it, and its inputs are not followed.
//! - A **supply net** (a supply pin of a library cell on it and no signal pin, such as the `VDD`
//!   and `VSS` a flow adds) is a constant: density 0, probability 1 for a power pin and 0 for a
//!   ground pin, source `constant`, one note (`PWR0065`). It has no driver and no signal output
//!   pin, so it carries no switching power. A user or SAIF value on it wins.
//! - A **uniform activity** ([`propagate_uniform`]) gives every net one density and one probability
//!   and propagates nothing, as `set_power_activity -global` of the reference tool does. Like
//!   that tool, it keeps the nets of the clock network at the activity of the fastest clock that
//!   reaches them, and it takes the output pins no net carries too. Unlike it, a net with a user value keeps the value and a constant of the
//!   timer (case analysis, tie cells and what they drive) stays a constant: both are our rules,
//!   since a given value is more specific than a general one and a constant does not toggle.
//! - An **output pin no net carries** (left out of the instance, or connected to nothing) gets
//!   the activity of the rule of its function like any output: a slot after the nets, which
//!   nothing reads ([`Activities::pin`]). A register with no connected output has its state
//!   from its slot; an unconnected `Q_N` takes the complement of the state.
//!
//! Asynchronous clear and preset are not modelled (the published methods do not); a note
//! (`PWR0024`) counts the registers whose control takes the input default.
//!
//! Order and solution: see `solve.rs`. In short, the nets are levelled by their
//! same-cycle reads; the strongly connected components of the graph with the register reads
//! are solved by sweeps, event-driven, and everything else is evaluated once, in order.
//!
//! Parallelism: the arcs, the levels, the components (trim and forward-backward steps, then a
//! serial search on what is left), the numbering of the members, the counts and the notes are
//! parallel (`craft_kernel::levels`, `cyclic_components`, `scatter`, `tree_reduce` in a fixed
//! tree); the evaluation is `craft_kernel::run_waves` over the condensation and, inside a
//! component, waves of chunks that write their slots in place (see `solve.rs`). Serial parts
//! (each stated where it is): the Tarjan search on at most the core bound after the steps, the
//! copy of a finished component into the design, the cut of a wave of few nets, and the user
//! values and clock sources (a few entries).
//!
//! Memory: the model holds per net a `Class` of 48 bytes, a forward level, a component and a
//! position (`u32` each) and the activity (24 bytes); per register its next-state table and
//! leaves; per cell of the design the pin list; per cell of the library one table per distinct
//! function. The arcs and the quotient graph are `u32` arrays by arc and net, dropped after the
//! levels. A chunk holds its output until its batch is appended (`4 * threads` chunks of at
//! most `TASK_COST` cost units, or one big component), and a component holds per net a slot
//! of 72 bytes, the value of the last sweep (24 bytes), three bit maps and its readers.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, LibCellId, NetId};
use craft_db::library::FnVar;
use craft_db::{LibSet, Snapshot};
use craft_kernel::{Job, Waves, cyclic_components, levels};
use sc_timing::Timer;
use sc_timing::source::PinKind;
use sc_timing::types::VertexId;

use crate::codes::{
    ASYNC_DEFAULT, BAD_ACTIVITY, BAD_UNIFORM, CLOCK_DUTY, CLOCK_PERIOD, CLOCK_SHARED, DEFAULTED,
    LOOP, NO_CLOCK, NO_FUNCTION, NO_LIBRARY, NO_SEQ_FUNCTION, NOT_SETTLED, TEST_DEFAULT,
    TOO_MANY_INPUTS, TOO_MANY_VARS, UNCONNECTED, UNIFORM, UNKNOWN_NET,
};
use crate::knobs::PowerKnobs;
use crate::prob::MAX_VARS;
use crate::rules::{Class, Kind, MasterRec, Model, NONE, PinFn, RegFn, SeqBad, id};
use crate::solve::{Comps, Params, SWEEPS_GUESS, solve};

/// A pin index of a library cell as a `u16`, `u16::MAX` when it does not fit.
fn pin_id(p: usize) -> u16 {
    u16::try_from(p).unwrap_or(u16::MAX)
}

/// `part` as a percentage of `total` (at least 1).
#[allow(
    clippy::cast_precision_loss,
    reason = "counts of nets are far below 2^52"
)]
fn percent(part: u64, total: usize) -> f64 {
    100.0 * part as f64 / total.max(1) as f64
}

/// The change of a probability or a relative change of a density below which the sweeps of a
/// component stop (as an error estimate).
pub const TOLERANCE: f64 = 1e-2;

/// Where the activity of a net comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivitySource {
    /// The default of an input port, or of a net nothing else sets.
    Default,
    /// A clock source, or a net of the clock network.
    Clock,
    /// Derived from the cell functions and the activities of the inputs.
    Propagated,
    /// Given by the user.
    User,
    /// The one value of a uniform activity (`propagate_uniform`), not given per net.
    Uniform,
    /// A net that is a constant (a tie cell, a case analysis, logic of them): density 0.
    Constant,
    /// Measured by a simulation and read from a SAIF file or a waveform.
    Annotated,
    /// Computed by the replay of an RTL trace on the netlist (`power.replay`).
    Simulated,
}

impl ActivitySource {
    /// The position of the source in a share array: default, clock, propagated, user, uniform,
    /// constant, annotated.
    #[must_use]
    pub fn index(self) -> usize {
        match self {
            ActivitySource::Default => 0,
            ActivitySource::Clock => 1,
            ActivitySource::Propagated => 2,
            ActivitySource::User => 3,
            ActivitySource::Uniform => 4,
            ActivitySource::Constant => 5,
            ActivitySource::Annotated => 6,
            ActivitySource::Simulated => 7,
        }
    }
}

/// The relative difference between the density of an annotated clock net and the density of its
/// clock in the constraints above which `PWR0062` is raised.
pub const CLOCK_TOLERANCE: f64 = 0.1;

/// The number of sources of an activity.
pub const SOURCES: usize = 8;

/// The activity of a net.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Activity {
    /// The transition density, in toggles per ns.
    pub density: f64,
    /// The static probability that the net is 1.
    pub prob: f64,
    /// Where the values come from.
    pub source: ActivitySource,
}

/// What the solution of the activities did. The numbers do not depend on the thread count.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SolveStats {
    /// The components of the graph of the nets that hold a cycle (register feedback).
    pub components: u64,
    /// The nets of the largest component.
    pub largest: u32,
    /// The most sweeps any component needed.
    pub sweeps: u32,
    /// The evaluations of nets: one per net on no cycle, and in a component one per net and
    /// sweep, without the nets a sweep skipped.
    pub evaluations: u64,
    /// The components not settled within `power.max_passes` sweeps.
    pub unsettled: u64,
    /// The waves of the condensation.
    pub waves: u64,
    /// The most chunks of one wave of the condensation.
    pub widest_wave_chunks: u64,
    /// The most chunks of one wave of one sweep over a component.
    pub widest_comp_chunks: u64,
}

/// The activities of the nets of the flat design.
#[derive(Clone, Debug, PartialEq)]
pub struct Activities {
    flat: Vec<Activity>,
    net_flat: Vec<u32>,
    /// The output pins no net carries, `(instance, pin of the cell)` in that order, and their
    /// activities.
    pins: Vec<(u32, u16)>,
    pin_acts: Vec<Activity>,
    solve: SolveStats,
    /// The counts of a replay for the cells, by instance; empty without one.
    cells: crate::counted::CellCounts,
}

impl Activities {
    /// The counts of the leakage states and internal power groups of the cells that a replay
    /// made. [`crate::analyse`] takes the power of a counted part from them.
    #[must_use]
    pub fn with_cell_counts(mut self, cells: crate::counted::CellCounts) -> Activities {
        self.cells = cells;
        self
    }

    /// The counts of the cells, empty when no replay made any.
    #[must_use]
    pub fn cell_counts(&self) -> &crate::counted::CellCounts {
        &self.cells
    }

    /// The activity of each net of the timing graph, by its index (`Timer::graph_net`).
    #[must_use]
    pub fn flat(&self) -> &[Activity] {
        &self.flat
    }

    /// The activity of design net `net`, `None` for a net that is not in the flat design.
    #[must_use]
    pub fn get(&self, net: NetId) -> Option<&Activity> {
        let f = *self.net_flat.get(net.index())?;
        if f == NONE {
            None
        } else {
            self.flat.get(f as usize)
        }
    }

    /// The activity of output pin `pin` (an index into the pins of the library cell) of instance
    /// `inst`, when no net carries the pin: the pin is left out of the instance or connected to
    /// nothing. `None` for a pin on a net, which has the activity of its net, and for a pin
    /// that is no signal output.
    #[must_use]
    pub fn pin(&self, inst: InstId, pin: u16) -> Option<&Activity> {
        let k = self.pins.binary_search(&(inst.raw(), pin)).ok()?;
        self.pin_acts.get(k)
    }

    /// What the solution did: the cyclic components, the sweeps and the evaluations.
    #[must_use]
    pub fn solve(&self) -> &SolveStats {
        &self.solve
    }

    /// The share of nets of each source: default, clock, propagated, user, uniform, constant,
    /// annotated, simulated.
    #[must_use]
    pub fn share(&self) -> [f64; SOURCES] {
        self.count()
            .map(|count| percent(count, self.flat.len()) / 100.0)
    }

    /// The number of nets of each source: default, clock, propagated, user, uniform, constant,
    /// annotated, simulated.
    #[must_use]
    pub fn count(&self) -> [u64; SOURCES] {
        craft_kernel::tree_reduce(
            &self.flat,
            craft_kernel::GRAIN,
            |chunk| {
                let mut n = [0_u64; SOURCES];
                for a in chunk {
                    n[a.source.index()] += 1;
                }
                n
            },
            |a, b| std::array::from_fn(|i| a[i] + b[i]),
        )
        .unwrap_or_default()
    }
}

/// The activity of every net of the flat design of `timer`, from the clocks of its mode, the
/// defaults of the knobs, the user values and the cell functions.
///
/// The activities do not depend on the corner, only on the mode the timer is built for, so
/// there is no scenario argument.
///
/// # Errors
/// `PWR0009` for a user value that is not valid, `PWR0010` for a user net that is not in the
/// flat design, `PWR0011` for a design without a library set, `PWR0012` for a design with
/// more cell inputs than the offsets hold, and the errors of the job (`KRN0003`, `KRN0004`).
pub fn propagate(
    timer: &Timer,
    snap: &Snapshot,
    knobs: &PowerKnobs,
    user: &BTreeMap<NetId, Activity>,
    job: &Job,
) -> Result<(Activities, Vec<Diagnostic>), Diagnostic> {
    propagate_with(timer, snap, knobs, user, job, craft_kernel::TASK_COST)
}

/// [`propagate`] with the cost of a chunk of work given: a test hook that makes the waves of a
/// small design several chunks. The result does not depend on it.
///
/// # Errors
/// As [`propagate`].
#[doc(hidden)]
#[allow(
    clippy::too_many_lines,
    reason = "setup, the solution and the notes of one run, in the order they happen"
)]
pub fn propagate_with(
    timer: &Timer,
    snap: &Snapshot,
    knobs: &PowerKnobs,
    user: &BTreeMap<NetId, Activity>,
    job: &Job,
    chunk_cost: u64,
) -> Result<(Activities, Vec<Diagnostic>), Diagnostic> {
    propagate_inner(timer, snap, knobs, user, None, job, chunk_cost)
}

/// The activity of every net with a **uniform activity**: `uniform = (density, prob)`, one
/// density in toggles per ns and one probability for every net, with no propagation (see the
/// module comment). `None` is [`propagate`].
///
/// # Errors
/// As [`propagate`]; `PWR0009` also for a uniform value that is not valid.
pub fn propagate_uniform(
    timer: &Timer,
    snap: &Snapshot,
    knobs: &PowerKnobs,
    user: &BTreeMap<NetId, Activity>,
    uniform: Option<(f64, f64)>,
    job: &Job,
) -> Result<(Activities, Vec<Diagnostic>), Diagnostic> {
    propagate_inner(
        timer,
        snap,
        knobs,
        user,
        uniform,
        job,
        craft_kernel::TASK_COST,
    )
}

#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "setup, the solution and the notes of one run, in the order they happen"
)]
fn propagate_inner(
    timer: &Timer,
    snap: &Snapshot,
    knobs: &PowerKnobs,
    user: &BTreeMap<NetId, Activity>,
    uniform: Option<(f64, f64)>,
    job: &Job,
    chunk_cost: u64,
) -> Result<(Activities, Vec<Diagnostic>), Diagnostic> {
    if let Some((density, prob)) = uniform
        && !(density.is_finite() && density >= 0.0 && (0.0..=1.0).contains(&prob))
    {
        return Err(Diagnostic::new(
            BAD_UNIFORM,
            format!(
                "uniform activity: density {density} and probability {prob} are not valid \
                 (density >= 0, 0 <= probability <= 1)"
            ),
        ));
    }
    let uniform = uniform.map(|(density, prob)| Activity {
        density,
        prob,
        source: ActivitySource::Uniform,
    });
    let mut diags: Vec<Diagnostic> = Vec::new();
    let design = &snap.design;
    let libs: &LibSet = design.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            NO_LIBRARY,
            "the design has no library set, so the cell functions are unknown",
        )
    })?;
    let graph = timer.graph();
    let nv = graph.vertices();
    let n_nets = graph.nets.driver.len();
    let n_pins = design.pins.len();

    // The defaults.
    let res = timer.resolved();
    let min_period = min_period(
        res.clocks
            .iter()
            .map(|c| (c.name.as_str(), c.period, c.generated.is_some())),
        &mut diags,
    );
    let in_density = if min_period.is_finite() {
        knobs.input_activity * 1000.0 / min_period
    } else {
        diags.push(Diagnostic::new(
            NO_CLOCK,
            "the constraints define no clock: the default input density is 0",
        ));
        0.0
    };
    let default = Activity {
        density: in_density,
        prob: knobs.input_duty,
        source: ActivitySource::Default,
    };

    // The library: the function of every pin and the sequential record of every cell.
    let masters: Vec<MasterRec> = craft_kernel::map_range(libs.cell_count() as usize, |i| {
        MasterRec::of(libs.master(LibCellId::new(id(i))))
    });

    // The pins of each cell, with their nets: one entry per vertex of a cell pin, in vertex
    // order, in a table by instance.
    let net_of_pin = |src: u32| -> u32 {
        design
            .pins
            .net
            .get(src)
            .and_then(|n| timer.graph_net(n))
            .unwrap_or(NONE)
    };
    let cell_vertices = craft_kernel::compact(nv, |v| {
        graph.is_live(id(v))
            && graph.vertex_src[v].0 < n_pins
            && timer.vertex_info(VertexId(id(v))).cell.is_some()
    });
    let pairs: Vec<(u32, (u16, u32))> = craft_kernel::map_range(cell_vertices.len(), |i| {
        let v = cell_vertices[i] as usize;
        let src = graph.vertex_src[v].0;
        let pin = timer.vertex_info(VertexId(id(v))).pin;
        (design.pins.inst.get(src).raw(), (pin, net_of_pin(src)))
    });
    // The library cell of each instance with pins.
    let lc_pairs: Vec<(u32, u32)> = craft_kernel::map_range(cell_vertices.len(), |i| {
        let v = cell_vertices[i] as usize;
        let src = graph.vertex_src[v].0;
        let lc = timer
            .vertex_info(VertexId(id(v)))
            .cell
            .map_or(NONE, LibCellId::raw);
        (design.pins.inst.get(src).raw(), lc)
    });
    drop(cell_vertices);
    let n_inst = design.insts.len() as usize;
    let pins = craft_kernel::csr_from_pairs(n_inst, &pairs)?;
    drop(pairs);
    let lcs = craft_kernel::csr_from_pairs(n_inst, &lc_pairs)?;
    drop(lc_pairs);
    job.check()?;

    // User values and annotated values: the annotated ones first, so that a user value wins on a
    // net that both reach, also through two design nets of one flat net.
    let mut fixed: BTreeMap<u32, Activity> = BTreeMap::new();
    // The flat nets that annotated nets of different values reach, each once.
    let mut conflicts: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    for annotated_pass in [true, false] {
        for (&net, a) in user {
            if matches!(
                a.source,
                ActivitySource::Annotated | ActivitySource::Simulated
            ) != annotated_pass
            {
                continue;
            }
            if !(a.density.is_finite() && a.density >= 0.0 && (0.0..=1.0).contains(&a.prob)) {
                return Err(Diagnostic::new(
                    BAD_ACTIVITY,
                    format!(
                        "net {}: density {} and probability {} are not valid (density >= 0, \
                         0 <= probability <= 1)",
                        net.raw(),
                        a.density,
                        a.prob
                    ),
                ));
            }
            let Some(f) = timer.graph_net(net) else {
                return Err(Diagnostic::new(
                    UNKNOWN_NET,
                    format!("net {} is not a net of the flat design", net.raw()),
                ));
            };
            if annotated_pass
                && let Some(prev) = fixed.get(&f)
                && (prev.density.to_bits() != a.density.to_bits()
                    || prev.prob.to_bits() != a.prob.to_bits())
            {
                conflicts.insert(f);
            }
            fixed.insert(
                f,
                Activity {
                    // A value read from a SAIF file, a waveform or a replay keeps its source; every
                    // other value is the user's.
                    source: if annotated_pass {
                        a.source
                    } else {
                        ActivitySource::User
                    },
                    ..*a
                },
            );
        }
    }
    if !conflicts.is_empty() {
        diags.push(Diagnostic::new(
            crate::codes::SAIF_ALIAS_CONFLICT,
            format!(
                "{} flat nets are joined from annotated nets of different values; the one with \
                 the higher net ID is used; the first: {}",
                conflicts.len(),
                conflicts
                    .iter()
                    .take(5)
                    .map(|&f| timer.net_name(f))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }

    // The supply nets (a supply pin of a cell on them, no signal pin): constants, with no
    // switching. A value of the user or of an activity annotation on one wins. By flat net, sorted.
    let supply: Vec<(u32, bool)> = {
        let mut v: Vec<(u32, bool)> = crate::annotation::supply_nets(design)
            .into_iter()
            .filter_map(|(n, power)| timer.graph_net(n).map(|f| (f, power)))
            .filter(|(f, _)| !fixed.contains_key(f))
            .collect();
        v.sort_unstable();
        v.dedup_by(|b, a| {
            a.0 == b.0 && {
                a.1 |= b.1;
                true
            }
        });
        v
    };
    if !supply.is_empty() {
        diags.push(Diagnostic::new(
            crate::codes::SUPPLY_CONSTANT,
            format!(
                "{} supply nets (a supply pin of a cell, no signal pin) are constants with \
                 density 0 and no switching power; the first: {}",
                supply.len(),
                supply
                    .iter()
                    .take(5)
                    .map(|&(f, _)| timer.net_name(f))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }

    // Clock sources: the net of each source vertex.
    let mut clock_src: BTreeMap<u32, (Activity, &str)> = BTreeMap::new();
    // The activity of each clock by its index, for the nets of the clock network.
    let mut clock_act: BTreeMap<u32, Activity> = BTreeMap::new();
    for &(v, id) in &res.clock_sources {
        let c = &res.clocks[id.0 as usize];
        let src = graph.vertex_src[v.0 as usize].0;
        let n = if src < n_pins {
            net_of_pin(src)
        } else {
            design
                .ports
                .net_of(craft_core::id::PortId::new(src - n_pins))
                .and_then(|n| timer.graph_net(n))
                .unwrap_or(NONE)
        };
        if n == NONE || !(c.period.is_finite() && c.period > 0.0) {
            continue;
        }
        let duty = duty(&c.name, &c.edges, c.period, &mut diags);
        // A replay measured its clock: the nets of the clock network take the period of the
        // trace, so that the clock nets and the data densities share one time base.
        let measured = fixed.get(&n).filter(|a| {
            a.source == ActivitySource::Simulated && a.density.is_finite() && a.density > 0.0
        });
        clock_act.entry(id.0).or_insert(match measured {
            Some(a) => Activity {
                density: a.density,
                prob: duty,
                source: ActivitySource::Clock,
            },
            None => Activity {
                density: 2000.0 / c.period,
                prob: duty,
                source: ActivitySource::Clock,
            },
        });
        if let Some((_, first)) = clock_src.get(&n) {
            diags.push(Diagnostic::new(
                CLOCK_SHARED,
                format!(
                    "clocks {first} and {} have their source on one net: the activity of {first} \
                     is used",
                    c.name
                ),
            ));
            continue;
        }
        clock_src.insert(
            n,
            (
                Activity {
                    density: 2000.0 / c.period,
                    prob: duty,
                    source: ActivitySource::Clock,
                },
                c.name.as_str(),
            ),
        );
    }
    // An annotated clock source keeps the measured density; a simulation at another clock than
    // the constraints is a mix of two time bases, so it is a warning.
    let source_kind = snap
        .design
        .ext::<crate::Annotation>(&crate::ACTIVITY)
        .map_or(
            crate::annotation::SourceKind::Saif,
            crate::annotation::Annotation::kind,
        );
    for (n, (clock, name)) in &clock_src {
        let Some(a) = fixed.get(n).filter(|a| {
            matches!(
                a.source,
                ActivitySource::Annotated | ActivitySource::Simulated
            )
        }) else {
            continue;
        };
        if clock.density > 0.0
            && (a.density - clock.density).abs() > CLOCK_TOLERANCE * clock.density
        {
            let text = if source_kind == crate::annotation::SourceKind::Replay {
                format!(
                    "clock {name}: the replay density of its source net is {} toggles per ns (a \
                     period of {} ns in the trace), the constraints give {} (a period of {} ns), \
                     a ratio of {:.3}; the nets of the clock network take the period of the \
                     trace, the slews and the nets with no entry use the constraints",
                    a.density,
                    2.0 / a.density,
                    clock.density,
                    2.0 / clock.density,
                    a.density / clock.density
                )
            } else {
                format!(
                    "clock {name}: the {} density of its source net is {} toggles per ns, the \
                     constraints give {} (2 over the period), a ratio of {:.3}; the nets with no \
                     entry, the input defaults and the slews use the constraints",
                    source_kind.label(),
                    a.density,
                    clock.density,
                    a.density / clock.density
                )
            };
            diags.push(Diagnostic::new(
                crate::annotation::codes(source_kind).clock_mismatch.clone(),
                text,
            ));
        }
    }
    let members = &timer.clock_net().members;
    // With a uniform activity the nets of the clock network keep the activity of the clock that
    // reaches them: the fastest of those that reach the driver (the clock the reference tool
    // finds at a pin).
    let fastest_clock = |dv: u32| -> Option<Activity> {
        timer
            .clock_net()
            .reach_at(VertexId(dv))
            .iter()
            .filter_map(|&(_, cid, _)| {
                clock_act
                    .get(&cid.0)
                    .map(|a| (res.clocks[cid.0 as usize].period, *a))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| x.1)
    };

    // Kind, function and inputs of every net, one net at a time in parallel.
    let mut model = Model {
        class: Vec::new(),
        masters,
        pins,
        regs: Vec::new(),
        default_prob: knobs.input_duty,
        period: if min_period.is_finite() {
            min_period / 1000.0
        } else {
            1.0
        },
    };
    // The output pins of cells that no net carries (left out of the instance, or connected to
    // nothing) take part like any other net: each is a slot after the nets, with the rule of its
    // function, and nothing reads it. The cell still dissipates at its output, and the power
    // takes its internal power at the load 0.
    let slot_start = arc_offsets(n_inst, |i| {
        let Some(&lc) = lcs.row(i).first() else {
            return 0;
        };
        let m = &model.masters[lc as usize];
        id((0..m.pins.len())
            .filter(|&p| m.is_output(p) && model.net_of(id(i), pin_id(p)) == NONE)
            .count())
    })?;
    let slots: Vec<(u32, u16)> = craft_kernel::fill_rows(&slot_start, (0, 0), |i, row| {
        // An instance of a module has no cell: no slots.
        let Some(&lc) = lcs.row(i).first() else {
            return;
        };
        let m = &model.masters[lc as usize];
        let outs =
            (0..m.pins.len()).filter(|&p| m.is_output(p) && model.net_of(id(i), pin_id(p)) == NONE);
        for (r, p) in row.iter_mut().zip(outs) {
            *r = (id(i), pin_id(p));
        }
    });
    drop(slot_start);
    let n_all = n_nets + slots.len();
    // The rule of the output pin `c.pin` of cell `c.lc`: its kind from the library.
    let rule = |mut c: Class| -> Class {
        let master = &model.masters[c.lc as usize];
        if master.gate.as_ref().is_some_and(|gr| gr.out == c.pin) {
            c.kind = Kind::Gate;
            return c;
        }
        let table = match &master.pins[c.pin as usize] {
            PinFn::None => {
                c.why = 1;
                return c;
            }
            PinFn::TooMany => {
                c.why = 2;
                return c;
            }
            PinFn::Table(t) => t,
        };
        match master.bad {
            Some(SeqBad::Missing(_)) => {
                c.why = 3;
                return c;
            }
            Some(SeqBad::TooLarge(_)) => {
                c.why = 4;
                return c;
            }
            None => {}
        }
        c.kind = if master.seq.is_some() {
            Kind::Seq
        } else {
            Kind::Comb
        };
        if c.kind == Kind::Comb {
            for v in table.vars() {
                if let FnVar::Pin(k) = *v
                    && model.net_of(c.inst, k) == NONE
                {
                    c.unconnected += 1;
                }
            }
        }
        c
    };
    let classify = |n: usize| -> Class {
        if n >= n_nets {
            let (inst, pin) = slots[n - n_nets];
            let lc = lcs.row(inst as usize).first().copied().unwrap_or(NONE);
            let c = Class {
                kind: Kind::Default,
                is_clock: false,
                why: 0,
                unconnected: 0,
                inst,
                lc,
                reg: NONE,
                pin,
                act: default,
            };
            return rule(c);
        }
        let dv = graph.nets.driver[n];
        let mut c = Class {
            kind: Kind::Default,
            is_clock: dv != NONE && members.contains(VertexId(dv)),
            why: 0,
            unconnected: 0,
            inst: NONE,
            lc: NONE,
            reg: NONE,
            pin: 0,
            act: default,
        };
        if let Some(a) = fixed.get(&id(n)) {
            c.kind = Kind::Fixed;
            c.act = *a;
            return c;
        }
        if graph.nets.tie[n] {
            c.kind = Kind::Fixed;
            c.act = Activity {
                density: 0.0,
                prob: if graph.nets.val[n] { 1.0 } else { 0.0 },
                source: ActivitySource::Constant,
            };
            return c;
        }
        if let Ok(k) = supply.binary_search_by_key(&id(n), |e| e.0) {
            c.kind = Kind::Fixed;
            c.act = Activity {
                density: 0.0,
                prob: if supply[k].1 { 1.0 } else { 0.0 },
                source: ActivitySource::Constant,
            };
            return c;
        }
        if let Some((a, _)) = clock_src.get(&id(n)) {
            c.kind = Kind::Fixed;
            c.act = *a;
            return c;
        }
        if let Some(u) = uniform {
            c.kind = Kind::Fixed;
            c.act = if c.is_clock {
                fastest_clock(dv).unwrap_or(u)
            } else {
                u
            };
            return c;
        }
        if dv == NONE {
            return c;
        }
        let info = timer.vertex_info(VertexId(dv));
        match info.kind {
            PinKind::InPort | PinKind::InOutPort => {
                c.kind = Kind::Fixed;
                return c;
            }
            PinKind::CellOut | PinKind::CellInOut => {}
            PinKind::OutPort | PinKind::CellIn | PinKind::CellOther(_) => return c,
        }
        let src = graph.vertex_src[dv as usize].0;
        let Some(lc) = info.cell.filter(|_| src < n_pins) else {
            return c;
        };
        c.inst = design.pins.inst.get(src).raw();
        c.lc = lc.raw();
        c.pin = info.pin;
        rule(c)
    };
    model.class = craft_kernel::map_range(n_all, classify);
    if let Some(u) = uniform {
        // The output pins no net carries take the uniform activity too, or the activity of the
        // clock when a buffer, an inverter or a clock gate on the clock network drives them (the
        // timer cuts a gate with several inputs that leads to no clock pin, so it is data).
        let on_clock: Vec<Option<Activity>> = craft_kernel::map_range(slots.len(), |k| {
            let n = id(n_nets + k);
            let c = &model.class[n as usize];
            let single = match c.kind {
                Kind::Gate => true,
                Kind::Comb => model.table(c).vars().len() == 1,
                _ => false,
            };
            let mut best: Option<Activity> = None;
            if single {
                model.reads(n, |m, back| {
                    let r = &model.class[m as usize];
                    if !back && r.is_clock && best.is_none_or(|b| r.act.density > b.density) {
                        best = Some(r.act);
                    }
                });
            }
            best
        });
        for (k, clock) in on_clock.into_iter().enumerate() {
            let c = &mut model.class[n_nets + k];
            c.kind = Kind::Fixed;
            c.why = 0;
            c.unconnected = 0;
            c.act = clock.unwrap_or(u);
        }
    }
    job.check()?;

    // The next-state function of every register output, with one level of its own loop
    // composed in. A register whose function does not fit the tables is a net of the default.
    let seq_nets = craft_kernel::compact(n_all, |n| model.class[n].kind == Kind::Seq);
    let built: Vec<Option<RegFn>> =
        craft_kernel::map_range(seq_nets.len(), |i| model.build_reg(seq_nets[i]));
    for (&n, r) in seq_nets.iter().zip(built) {
        if let Some(r) = r {
            model.class[n as usize].reg = id(model.regs.len());
            model.regs.push(r);
        } else {
            let c = &mut model.class[n as usize];
            c.kind = Kind::Default;
            c.why = 4;
        }
    }
    drop(seq_nets);
    job.check()?;

    // The order. The forward arcs (reads of the same cycle) give the levels, and the nets on or
    // behind a loop of them, which have no order. Then all arcs give the components and the
    // condensation. A net whose activity is set before the run is not part of the graph.
    let steady = |n: u32| matches!(model.class[n as usize].kind, Kind::Fixed | Kind::Default);
    let forward = arcs(&model, n_all, |s, d, back| {
        (!back && !steady(s)).then_some((s, d))
    })?;
    let succ = craft_kernel::csr_from_pairs(n_all, &forward)?;
    drop(forward);
    job.check()?;
    let fwd = levels(n_all, &succ, || job.check())?;
    drop(succ);
    // The nets on or behind a loop, which the levels do not reach.
    let loops: Vec<u32> = craft_kernel::compact(n_all, |n| fwd.level[n] == u32::MAX);
    let all = arcs(&model, n_all, |s, d, _| {
        (!steady(s) && fwd.level[s as usize] != u32::MAX && fwd.level[d as usize] != u32::MAX)
            .then_some((s, d))
    })?;
    let succ = craft_kernel::csr_from_pairs(n_all, &all)?;
    job.check()?;
    let mut cyc = cyclic_components(n_all, &succ, || job.check())?;
    drop(succ);
    // Members in the order of their forward levels, where each sweep evaluates them. Each
    // component sorts in place, a big one in parallel.
    craft_kernel::for_chunks_mut(&mut cyc.comps, 64, |_, chunk| {
        for v in chunk {
            if v.len() > craft_kernel::GRAIN {
                craft_kernel::sort_by_key(v, |&n| (fwd.level[n as usize], n));
            } else {
                v.sort_unstable_by_key(|&n| (fwd.level[n as usize], n));
            }
        }
    });
    let start = craft_kernel::row_offsets(cyc.comps.len(), |c| id(cyc.comps[c].len())).ok_or_else(
        || {
            Diagnostic::new(
                TOO_MANY_INPUTS,
                "the nets of the components do not fit the 32-bit offsets",
            )
        },
    )?;
    let flat = craft_kernel::fill_rows(&start, 0_u32, |c, row| row.copy_from_slice(&cyc.comps[c]));
    let comp = cyc.comp;
    drop(cyc.comps);
    // The position of each net in its component.
    let pos = craft_kernel::scatter(n_all, 0, flat.len(), |k| {
        let c = start.partition_point(|&s| s as usize <= k) - 1;
        Some((flat[k], id(k - start[c] as usize)))
    });
    let members = |c: usize| &flat[start[c] as usize..start[c + 1] as usize];
    let cost: Vec<u32> = craft_kernel::map_range(start.len() - 1, |c| {
        members(c)
            .iter()
            .fold(0_u32, |s, &n| s.saturating_add(model.cost(n)))
            .saturating_mul(SWEEPS_GUESS)
    });
    let rep = |n: u32| -> u32 {
        let c = comp[n as usize];
        if c == NONE { n } else { members(c as usize)[0] }
    };
    // The condensation: an arc of the graph between two items, a net on no cycle or a component
    // represented by its first member.
    let between = craft_kernel::compact(all.len(), |i| rep(all[i].0) != rep(all[i].1));
    let quotient: Vec<(u32, u32)> = craft_kernel::map_range(between.len(), |i| {
        let (s, d) = all[between[i] as usize];
        (rep(s), rep(d))
    });
    drop(between);
    drop(all);
    let qsucc = craft_kernel::csr_from_pairs(n_all, &quotient)?;
    drop(quotient);
    let mut lv = levels(n_all, &qsucc, || job.check())?;
    drop(qsucc);
    // Items: the nets that are not fixed, not on or behind a loop and not the later members of
    // a component. The others have no arc and sit in wave 0, which they leave.
    let item = |n: usize| {
        !steady(id(n)) && fwd.level[n] != u32::MAX && (comp[n] == NONE || rep(id(n)) == id(n))
    };
    let n_other = n_all - craft_kernel::compact(n_all, item).len();
    lv.level = craft_kernel::map_range(n_all, |n| if item(n) { lv.level[n] } else { u32::MAX });
    if let Some(w0) = lv.waves.first_mut() {
        *w0 -= u32::try_from(n_other).unwrap_or(u32::MAX);
    }
    let waves = Waves::new(&lv);
    drop(lv);
    let comps = Comps {
        comp,
        flat,
        start,
        pos,
        cost,
        fwd: fwd.level,
    };

    // The solution.
    let params = Params {
        max_sweeps: usize::try_from(knobs.max_passes).unwrap_or(1).max(1),
        dscale: in_density.max(1e-9),
        chunk_cost,
    };
    let acts0: Vec<Activity> = model.class.iter().map(|c| c.act).collect();
    let solved = solve(&model, &comps, &waves, acts0, &params, job);
    job.check()?;
    drop(waves);
    if let Some((residual, size, sweeps)) = solved.worst {
        diags.push(Diagnostic::new(
            NOT_SETTLED,
            format!(
                "{} of {} components of nets with register feedback did not settle in {} sweeps \
                 (power.max_passes); the worst has {size} nets and an estimated error of \
                 {residual:.4} after {sweeps} sweeps",
                solved.stats.unsettled, solved.stats.components, params.max_sweeps
            ),
        ));
    }
    let mut acts = solved.acts;

    // Nets on a loop keep the default activity.
    if !loops.is_empty() {
        diags.push(Diagnostic::new(
            LOOP,
            format!(
                "{} nets are on a combinational loop or behind one and take the default \
                 activity",
                loops.len()
            ),
        ));
    }
    drop(loops);
    if let Some(u) = uniform {
        let n = craft_kernel::tree_reduce(
            &acts[..n_nets],
            craft_kernel::GRAIN,
            |chunk| {
                chunk
                    .iter()
                    .filter(|a| a.source == ActivitySource::Uniform)
                    .count() as u64
            },
            |a, b| a + b,
        )
        .unwrap_or(0);
        diags.push(Diagnostic::new(
            UNIFORM,
            format!(
                "uniform activity: density {} toggles per ns, probability {} on {n} of {} nets, \
                 with no propagation; nets of the clock network keep the activity of the \
                 fastest clock that reaches them, constants, user values and annotated values stay",
                u.density, u.prob, n_nets
            ),
        ));
    }
    let notes = tally(&model, &acts);
    diags.extend(notes.diagnostics());
    // The slots leave the table of the nets: they have no net, only the pin of their cell.
    let slot_acts = acts.split_off(n_nets);
    let net_flat = craft_kernel::map_range(design.nets.len() as usize, |i| {
        timer.graph_net(NetId::new(id(i))).unwrap_or(NONE)
    });
    let out = Activities {
        flat: acts,
        net_flat,
        pins: slots,
        pin_acts: slot_acts,
        solve: solved.stats,
        cells: crate::counted::CellCounts::default(),
    };
    let by = out.count();
    let total = out.flat.len().max(1);
    let st = out.solve;
    diags.push(Diagnostic::new(
        DEFAULTED,
        format!(
            "{} of {} nets ({:.1} percent) take a default activity (power.input_activity {} per \
             cycle of the fastest clock = {:.4} toggles per ns, power.input_duty {}); by source: \
             default {}, clock {}, propagated {}, user {}, uniform {}, constant {}, annotated {}; {} evaluations, {} components with \
             register feedback (largest {} nets, at most {} sweeps); inputs are independent",
            by[0],
            out.flat.len(),
            percent(by[0], total),
            knobs.input_activity,
            in_density,
            knobs.input_duty,
            by[0],
            by[1],
            by[2],
            by[3],
            by[4],
            by[5],
            by[6],
            st.evaluations,
            st.components,
            st.largest,
            st.sweeps
        ),
    ));
    Ok((out, diags))
}

/// The duty of a clock from the first two edges of its waveform: 0.5 with `PWR0015` when there
/// are fewer than two, or when they are a whole period apart (the constraints reader refuses
/// both, so this is the check by itself).
fn duty(name: &str, edges: &[f64], period: f64, diags: &mut Vec<Diagnostic>) -> f64 {
    let [first, second, ..] = edges else {
        diags.push(Diagnostic::new(
            CLOCK_DUTY,
            format!("clock {name} has fewer than two waveform edges: duty 0.5"),
        ));
        return 0.5;
    };
    let d = ((second - first) / period).rem_euclid(1.0);
    if d == 0.0 {
        diags.push(Diagnostic::new(
            CLOCK_DUTY,
            format!("clock {name} has its first two waveform edges a period apart: duty 0.5"),
        ));
        return 0.5;
    }
    d
}

/// The shortest period of the clocks `(name, period in ps, generated)`, infinite when none has
/// one. `PWR0007` for a clock that is not generated and has no period.
fn min_period<'a>(
    clocks: impl Iterator<Item = (&'a str, f64, bool)>,
    diags: &mut Vec<Diagnostic>,
) -> f64 {
    let mut min = f64::INFINITY;
    for (name, period, generated) in clocks {
        if period.is_finite() && period > 0.0 {
            min = min.min(period);
        } else if !generated {
            diags.push(Diagnostic::new(
                CLOCK_PERIOD,
                format!("clock {name} has the period {period} ps"),
            ));
        }
    }
    min
}

/// The offsets of a table with `n` rows of `count(row)` items; `PWR0012` when the items do not
/// fit `u32`.
fn arc_offsets(n: usize, count: impl Fn(usize) -> u32 + Sync) -> Result<Vec<u32>, Diagnostic> {
    craft_kernel::row_offsets(n, count).ok_or_else(|| {
        Diagnostic::new(
            TOO_MANY_INPUTS,
            "the design has more cell inputs than the 32-bit offsets of the arc tables hold \
             (4294967295)",
        )
    })
}

/// The arcs of the graph of the nets as `(from, to)` pairs, in the order of the net that reads:
/// `map(from, to, back)` gives the pair, or `None` to leave the arc out.
fn arcs(
    model: &Model,
    n_nets: usize,
    map: impl Fn(u32, u32, bool) -> Option<(u32, u32)> + Sync,
) -> Result<Vec<(u32, u32)>, Diagnostic> {
    let offsets = arc_offsets(n_nets, |n| {
        let mut k = 0_u32;
        model.reads(id(n), |m, back| {
            if map(m, id(n), back).is_some() {
                k += 1;
            }
        });
        k
    })?;
    Ok(craft_kernel::fill_rows(&offsets, (0, 0), |n, row| {
        let mut k = 0;
        model.reads(id(n), |m, back| {
            if let Some(p) = map(m, id(n), back) {
                row[k] = p;
                k += 1;
            }
        });
    }))
}

/// A count of nets with the name of the first cell, for one note. Combined in the order of the
/// nets, so the first is the first of the design.
#[derive(Default)]
struct Tally {
    n: u64,
    first: Option<String>,
}

impl Tally {
    fn add(&mut self, cell: impl FnOnce() -> String) {
        self.n += 1;
        if self.first.is_none() {
            self.first = Some(cell());
        }
    }

    fn merge(mut self, other: Tally) -> Tally {
        self.n += other.n;
        if self.first.is_none() {
            self.first = other.first;
        }
        self
    }

    fn first(&self) -> &str {
        self.first.as_deref().unwrap_or_default()
    }
}

/// What the nets say about the cells that give them an activity.
#[derive(Default)]
struct Notes {
    no_function: Tally,
    too_many: Tally,
    seq: Tally,
    test_default: Tally,
    async_default: Tally,
    unconnected: u64,
}

impl Notes {
    fn merge(self, o: Notes) -> Notes {
        Notes {
            no_function: self.no_function.merge(o.no_function),
            too_many: self.too_many.merge(o.too_many),
            seq: self.seq.merge(o.seq),
            test_default: self.test_default.merge(o.test_default),
            async_default: self.async_default.merge(o.async_default),
            unconnected: self.unconnected + o.unconnected,
        }
    }

    fn diagnostics(&self) -> Vec<Diagnostic> {
        let mut d = Vec::new();
        if self.no_function.n > 0 {
            d.push(Diagnostic::new(
                NO_FUNCTION,
                format!(
                    "{} output nets of cells without a function (first: {}) take the default \
                     activity",
                    self.no_function.n,
                    self.no_function.first()
                ),
            ));
        }
        if self.too_many.n > 0 {
            d.push(Diagnostic::new(
                TOO_MANY_VARS,
                format!(
                    "{} output nets of cells with a function of more than {MAX_VARS} variables \
                     (first: {}) take the default activity",
                    self.too_many.n,
                    self.too_many.first()
                ),
            ));
        }
        if self.seq.n > 0 {
            d.push(Diagnostic::new(
                NO_SEQ_FUNCTION,
                format!(
                    "{} output nets of registers or latches without a usable next-state or \
                     clock function (first: {}) take the default activity",
                    self.seq.n,
                    self.seq.first()
                ),
            ));
        }
        if self.unconnected > 0 {
            d.push(Diagnostic::new(
                UNCONNECTED,
                format!(
                    "{} function inputs of cells are not connected: probability 0.5, density 0",
                    self.unconnected
                ),
            ));
        }
        if self.test_default.n > 0 {
            d.push(Diagnostic::new(
                TEST_DEFAULT,
                format!(
                    "{} clock gates take the default activity on their test enable (first: {}): \
                     the gated clock runs at least as often as that test enable is 1",
                    self.test_default.n,
                    self.test_default.first()
                ),
            ));
        }
        if self.async_default.n > 0 {
            d.push(Diagnostic::new(
                ASYNC_DEFAULT,
                format!(
                    "{} registers have an asynchronous clear or preset on a net that takes the \
                     default activity (first: {}): the register outputs do not model it",
                    self.async_default.n,
                    self.async_default.first()
                ),
            ));
        }
        d
    }
}

/// The notes of the design: a parallel reduction over the nets in a fixed tree, so the counts and
/// the first cell of each note do not depend on the thread count.
fn tally(model: &Model, acts: &[Activity]) -> Notes {
    let ids: Vec<u32> = craft_kernel::map_range(model.class.len(), id);
    let leaf = |chunk: &[u32]| -> Notes {
        let mut t = Notes::default();
        for &n in chunk {
            let c = &model.class[n as usize];
            t.unconnected += u64::from(c.unconnected);
            if c.lc == NONE {
                continue;
            }
            let m = &model.masters[c.lc as usize];
            match c.why {
                1 => t.no_function.add(|| m.name.clone()),
                2 => t.too_many.add(|| format!("{}, output function", m.name)),
                4 => t.too_many.add(|| {
                    let which = match m.bad {
                        Some(SeqBad::TooLarge(w) | SeqBad::Missing(w)) => w,
                        None => "next_state",
                    };
                    format!("{}, {which}", m.name)
                }),
                3 => t.seq.add(|| {
                    let which = match m.bad {
                        Some(SeqBad::Missing(w) | SeqBad::TooLarge(w)) => w,
                        None => "next_state",
                    };
                    format!("{}, no {which}", m.name)
                }),
                _ => {}
            }
            if c.kind == Kind::Seq && !m.async_pins.is_empty() {
                // One count per register cell: its first output that has a rule.
                let first = model.pins.row(c.inst as usize).iter().find(|&&(_, x)| {
                    x != NONE
                        && model.class[x as usize].kind == Kind::Seq
                        && model.class[x as usize].inst == c.inst
                });
                let defaulted = m.async_pins.iter().any(|&p| {
                    let x = model.net_of(c.inst, p);
                    x != NONE && acts[x as usize].source == ActivitySource::Default
                });
                if first.is_some_and(|&(_, x)| x == n) && defaulted {
                    t.async_default.add(|| m.name.clone());
                }
            }
            if c.kind == Kind::Gate {
                let test = m.gate.as_ref().and_then(|g| g.test);
                let net = test.map_or(NONE, |p| model.net_of(c.inst, p));
                if net != NONE && acts[net as usize].source == ActivitySource::Default {
                    t.test_default.add(|| m.name.clone());
                }
            }
        }
        t
    };
    craft_kernel::tree_reduce(&ids, craft_kernel::GRAIN, leaf, Notes::merge).unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    use craft_db::Csr;
    use craft_db::library::{Aig, Function, SeqKind, Sequential};

    use crate::rules::Class;

    fn big() -> Function {
        let n: u16 = 13;
        Function::Aig(Aig {
            vars: (0..n).map(FnVar::Pin).collect(),
            ands: vec![[2, 4]],
            output: 2 * (u32::from(n) + 1),
        })
    }

    fn d() -> Function {
        Function::TruthTable {
            vars: vec![FnVar::Pin(0)],
            bits: 0b10,
        }
    }

    fn seq(next: Option<Function>, clk: Option<Function>) -> Sequential {
        Sequential {
            kind: SeqKind::Flop,
            clocked_on: clk,
            next_state: next,
            clear: None,
            preset: None,
            clocked_on_also: None,
            clear_preset_var1: None,
            clear_preset_var2: None,
            clock_gate: None,
            scan: None,
        }
    }

    /// The register that has a function missing or too large, by which one.
    #[test]
    fn a_register_function_that_is_missing_or_too_large_is_named() {
        let q = Function::TruthTable {
            vars: vec![FnVar::State(0)],
            bits: 0b10,
        };
        let rec = |s: Sequential| MasterRec::build("flop", &[Some(&q)], Some(&s));
        assert!(rec(seq(Some(d()), Some(d()))).bad.is_none());
        assert_eq!(
            rec(seq(None, Some(d()))).bad,
            Some(SeqBad::Missing("next_state"))
        );
        assert_eq!(
            rec(seq(Some(d()), None)).bad,
            Some(SeqBad::Missing("clocked_on"))
        );
        assert_eq!(
            rec(seq(Some(big()), Some(d()))).bad,
            Some(SeqBad::TooLarge("next_state"))
        );
        assert_eq!(
            rec(seq(Some(d()), Some(big()))).bad,
            Some(SeqBad::TooLarge("clocked_on"))
        );
    }

    fn model_of(rec: MasterRec, why: u8) -> Model {
        let act = Activity {
            density: 0.0,
            prob: 0.5,
            source: ActivitySource::Default,
        };
        Model {
            class: vec![Class {
                kind: Kind::Default,
                is_clock: false,
                why,
                unconnected: 0,
                inst: 0,
                lc: 0,
                reg: NONE,
                pin: 0,
                act,
            }],
            masters: vec![rec],
            pins: Csr::default(),
            regs: Vec::new(),
            default_prob: 0.5,
            period: 1.0,
        }
    }

    /// The notes name the code, the count, the cell and the function of each cause.
    #[test]
    fn the_notes_of_a_register_name_the_cell_and_the_function() {
        let q = Function::TruthTable {
            vars: vec![FnVar::State(0)],
            bits: 0b10,
        };
        let acts = vec![Activity {
            density: 0.0,
            prob: 0.5,
            source: ActivitySource::Default,
        }];
        let rec =
            |s: Sequential| MasterRec::build("sky130_fd_sc_hd__dfxtp_1", &[Some(&q)], Some(&s));
        // A missing clock function: `PWR0013`.
        let m = model_of(rec(seq(Some(d()), None)), 3);
        let d3 = tally(&m, &acts).diagnostics();
        assert_eq!(d3.len(), 1);
        assert_eq!(d3[0].code(), NO_SEQ_FUNCTION);
        assert!(
            d3[0].message.starts_with("1 output nets")
                && d3[0]
                    .message
                    .contains("(first: sky130_fd_sc_hd__dfxtp_1, no clocked_on)"),
            "{}",
            d3[0].message
        );
        // A next state of 13 variables is a function that is too large: `PWR0003`.
        let m = model_of(rec(seq(Some(big()), Some(d()))), 4);
        let d4 = tally(&m, &acts).diagnostics();
        assert_eq!(d4.len(), 1);
        assert_eq!(d4[0].code(), TOO_MANY_VARS);
        assert!(
            d4[0].message.contains("more than 12 variables")
                && d4[0]
                    .message
                    .contains("(first: sky130_fd_sc_hd__dfxtp_1, next_state)"),
            "{}",
            d4[0].message
        );
        // `PWR0002` is for an output without a function and keeps its meaning.
        let m = model_of(rec(seq(Some(d()), Some(d()))), 1);
        let d1 = tally(&m, &acts).diagnostics();
        assert_eq!(d1[0].code(), NO_FUNCTION);
    }

    /// Cell inputs that do not fit the offsets are `PWR0012`, not `PWR0011`.
    #[test]
    fn more_cell_inputs_than_the_offsets_hold_is_its_own_error() {
        assert_eq!(arc_offsets(3, |_| 5).unwrap(), vec![0, 5, 10, 15]);
        let e = arc_offsets(3, |_| u32::MAX).unwrap_err();
        assert_eq!(e.code(), TOO_MANY_INPUTS);
        assert!(e.message.contains("more cell inputs"), "{}", e.message);
        assert_ne!(e.code(), NO_LIBRARY);
    }

    /// A waveform without a duty takes 0.5 and a note names the clock; a waveform with one keeps
    /// it.
    #[test]
    fn a_waveform_without_a_duty_is_a_note() {
        let mut diags = Vec::new();
        assert!((duty("c", &[0.0, 2500.0], 10_000.0, &mut diags) - 0.25).abs() < 1e-12);
        assert_eq!(diags.len(), 0);
        assert!((duty("one", &[0.0], 10_000.0, &mut diags) - 0.5).abs() < 1e-12);
        assert!((duty("span", &[0.0, 10_000.0], 10_000.0, &mut diags) - 0.5).abs() < 1e-12);
        assert_eq!(diags.len(), 2);
        assert!(diags.iter().all(|d| d.code() == CLOCK_DUTY));
        assert_eq!(
            diags[0].message,
            "clock one has fewer than two waveform edges: duty 0.5"
        );
        assert_eq!(
            diags[1].message,
            "clock span has its first two waveform edges a period apart: duty 0.5"
        );
    }

    /// A clock without a period is `PWR0007` with its name (the timer rejects one before, so
    /// this is the check by itself); a generated clock has no period of its own and is skipped.
    #[test]
    fn a_clock_without_a_period_is_a_warning() {
        let mut diags = Vec::new();
        let m = min_period(
            [
                ("a", 10_000.0, false),
                ("b", f64::NAN, false),
                ("g", 0.0, true),
                ("c", 4_000.0, false),
                ("z", -1.0, false),
            ]
            .into_iter(),
            &mut diags,
        );
        assert!((m - 4_000.0).abs() < 1e-9);
        assert_eq!(diags.len(), 2);
        assert!(diags.iter().all(|d| d.code() == CLOCK_PERIOD));
        assert_eq!(diags[0].message, "clock b has the period NaN ps");
        assert_eq!(diags[1].message, "clock z has the period -1 ps");
        let mut diags = Vec::new();
        assert!(min_period(std::iter::empty(), &mut diags).is_infinite());
        assert_eq!(diags.len(), 0);
    }
}
