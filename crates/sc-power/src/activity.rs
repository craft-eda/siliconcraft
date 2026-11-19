//! The activity of every net: a transition density and a signal probability.
//!
//! The method, stated in the report of a power run:
//!
//! - A **primary input** without a user value has the knob values `power.input_activity`
//!   (transitions per cycle of the fastest clock, turned into a density by its period) and
//!   `power.input_duty`.
//! - A **clock** source toggles twice per period of its clock, with the duty of its waveform.
//!   Buffers, inverters and gates between the source and the clock pins follow from their
//!   functions, like any other net.
//! - A **combinational output** has the probability and the transition density of its Liberty
//!   function over the activities of its input nets, for independent inputs (see [`crate::prob`]).
//! - A **register output** is not propagated through the flop as if it were combinational.
//!   Its probability is the probability of the data input. A flop captures once per cycle, so
//!   its output cannot toggle more often than its data input, and under temporal independence
//!   of the data between cycles (Ghosh et al. 1992) it toggles with the probability
//!   `2 p (1 - p)` per cycle. The density is the smaller of the data density and
//!   `2 p (1 - p)` times the capture rate (half the toggle rate of its clock net). A latch
//!   passes the density of its data while it is open: the data density times the probability
//!   of its enable.
//! - An **integrated clock gate** toggles its output with its clock while the enable is 1:
//!   the clock density times the probability of the enable (or of the test enable). The
//!   enable is latched while the clock is low, so a change of the enable alone adds no edge
//!   to the output.
//! - A net with a **user** activity has it, and its inputs are not followed.
//!
//! The values of register outputs depend on their own fan-in, so the run repeats passes over
//! the design until no probability or density changes by more than [`TOLERANCE`], at most
//! `power.max_passes`.
//!
//! Parallelism: the nets are levelled once (`sc_kernel::levels`) and a pass runs the levels
//! with `sc_kernel::run_waves`, cut by the cost of the cell functions. A level reads only
//! earlier levels and the values of the last pass, so the result does not depend on the
//! thread count. Serial: the setup (one pass over the graph vertices and the nets that groups
//! pins by cell, linear in the design and run once) and the append of each chunk (a copy of
//! its values and the change check, cheaper than the evaluation of the function it follows).
//!
//! Memory: the model holds a few `u32` arrays by vertex and by net, the pin list of each cell
//! and one table per distinct cell function; the activities are 24 bytes per net. A chunk holds
//! its output until its batch is appended, so the working memory beyond that is `4 * threads`
//! chunks of at most `TASK_COST` cost units, and the evaluation of a function uses a stack
//! buffer of `2^6` weights (a heap buffer of at most `2^12` for a larger cell, which is rare).

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_core::id::{LibCellId, NetId};
use sc_db::library::{FnVar, SeqKind};
use sc_db::{Csr, LibSet, Snapshot};
use sc_kernel::{Job, Waves, levels, run_waves};
use sc_timing::Timer;
use sc_timing::source::PinKind;
use sc_timing::types::VertexId;

use crate::codes::{
    BAD_ACTIVITY, CLOCK_PERIOD, DEFAULTED, LOOP, NO_CLOCK, NO_FUNCTION, NO_LIBRARY, NOT_SETTLED,
    TOO_MANY_VARS, UNCONNECTED, UNKNOWN_NET,
};
use crate::knobs::PowerKnobs;
use crate::prob::{MAX_VARS, Table};

const NONE: u32 = u32::MAX;

/// An index as a `u32`, `NONE` when it does not fit.
fn id(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(NONE)
}

/// `part` as a percentage of `total` (at least 1).
#[allow(
    clippy::cast_precision_loss,
    reason = "counts of nets are far below 2^52"
)]
fn percent(part: u64, total: usize) -> f64 {
    100.0 * part as f64 / total.max(1) as f64
}

/// The change of a probability or a density below which a pass counts as settled.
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
}

impl ActivitySource {
    /// The position of the source in a share array: default, clock, propagated, user.
    #[must_use]
    pub fn index(self) -> usize {
        match self {
            ActivitySource::Default => 0,
            ActivitySource::Clock => 1,
            ActivitySource::Propagated => 2,
            ActivitySource::User => 3,
        }
    }
}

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

/// The activities of the nets of the flat design.
#[derive(Clone, Debug, PartialEq)]
pub struct Activities {
    flat: Vec<Activity>,
    net_flat: Vec<u32>,
}

impl Activities {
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

    /// The share of nets of each source: default, clock, propagated, user.
    #[must_use]
    pub fn share(&self) -> [f64; 4] {
        self.count()
            .map(|count| percent(count, self.flat.len()) / 100.0)
    }

    /// The number of nets of each source: default, clock, propagated, user.
    #[must_use]
    pub fn count(&self) -> [u64; 4] {
        let mut n = [0_u64; 4];
        for a in &self.flat {
            n[a.source.index()] += 1;
        }
        n
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The activity is set before the run and does not change.
    Fixed,
    /// A combinational output: evaluated from its function.
    Comb,
    /// A register or latch output.
    Seq,
    /// The output of an integrated clock gate.
    Gate,
    /// Nothing sets it: the default.
    Default,
}

struct SeqRec {
    latch: bool,
    next: Table,
    clk: Table,
}

struct GateRec {
    out: u16,
    clk: u16,
    en: u16,
    test: Option<u16>,
}

/// The function of one output pin of a library cell.
enum PinFn {
    /// The pin is not an output, or has no function.
    None,
    /// The function has more variables than the method evaluates.
    TooMany,
    Table(Table),
}

/// What a library cell gives the activity: the function of each pin and the sequential record.
/// Made once per cell of the library, so the nets of the design only look it up.
struct MasterRec {
    name: String,
    pins: Vec<PinFn>,
    seq: Option<SeqRec>,
    /// The cell is a register or latch whose next-state or clock function is missing or too large.
    seq_bad: bool,
    gate: Option<GateRec>,
}

impl MasterRec {
    fn of(master: &sc_db::library::Master) -> MasterRec {
        let pins = master
            .pins
            .iter()
            .map(|p| match &p.function {
                None => PinFn::None,
                Some(f) => Table::of(f).map_or(PinFn::TooMany, PinFn::Table),
            })
            .collect();
        let mut rec = MasterRec {
            name: master.name.clone(),
            pins,
            seq: None,
            seq_bad: false,
            gate: None,
        };
        if let Some(s) = &master.seq {
            if let Some(cg) = &s.clock_gate {
                rec.gate = Some(GateRec {
                    out: cg.out,
                    clk: cg.clock,
                    en: cg.enable,
                    test: cg.test_pin,
                });
            } else if matches!(s.kind, SeqKind::Flop | SeqKind::Latch) {
                let next = s.next_state.as_ref().and_then(|f| Table::of(f).ok());
                let clk = s.clocked_on.as_ref().and_then(|f| Table::of(f).ok());
                match (next, clk) {
                    (Some(next), Some(clk)) => {
                        rec.seq = Some(SeqRec {
                            latch: s.kind == SeqKind::Latch,
                            next,
                            clk,
                        });
                    }
                    _ => rec.seq_bad = true,
                }
            }
        }
        rec
    }
}

/// What the setup finds out about one net.
#[derive(Clone, Copy)]
struct Class {
    kind: Kind,
    is_clock: bool,
    /// Why the net takes the default: 1 no function, 2 a function that is too large.
    why: u8,
    /// The function inputs that are not connected.
    unconnected: u8,
    /// The connected inputs of a combinational output.
    fan_in: u8,
    inst: u32,
    lc: u32,
    pin: u16,
    act: Activity,
}

struct Model {
    class: Vec<Class>,
    masters: Vec<MasterRec>,
    pins: Csr<(u16, u32)>,
}

fn table_cost(t: &Table) -> u32 {
    let v = t.vars().len();
    (id(v) << v.min(20)) / 8
}

impl Model {
    fn net_of(&self, inst: u32, pin: u16) -> u32 {
        for &(p, n) in self.pins.row(inst as usize) {
            if p == pin {
                return n;
            }
        }
        NONE
    }

    /// The function of the output of net `n`.
    fn table(&self, c: &Class) -> &Table {
        match &self.masters[c.lc as usize].pins[c.pin as usize] {
            PinFn::Table(t) => t,
            _ => unreachable!("a combinational or register output has a table"),
        }
    }

    fn cost(&self, n: u32) -> u32 {
        let c = &self.class[n as usize];
        1 + match c.kind {
            Kind::Comb => table_cost(self.table(c)),
            Kind::Seq => {
                let s = self.masters[c.lc as usize].seq.as_ref();
                table_cost(self.table(c))
                    + s.map_or(0, |s| table_cost(&s.next) + table_cost(&s.clk))
            }
            _ => 0,
        }
    }
}

/// The probability and density of the output of `table` over the nets of `inst`; `state` is the
/// stored state of a register (`State(1)` is its complement).
fn eval_table(
    model: &Model,
    acts: &[Activity],
    inst: u32,
    table: &Table,
    state: Option<(f64, f64)>,
) -> (f64, f64) {
    let mut probs = [0.0; MAX_VARS];
    let mut dens = [0.0; MAX_VARS];
    for (idx, var) in table.vars().iter().enumerate() {
        let (prob, density) = match *var {
            FnVar::Pin(pin) => {
                let net = model.net_of(inst, pin);
                if net == NONE {
                    (0.5, 0.0)
                } else {
                    let act = &acts[net as usize];
                    (act.prob, act.density)
                }
            }
            FnVar::State(0) => state.unwrap_or((0.5, 0.0)),
            FnVar::State(_) => state.map_or((0.5, 0.0), |(prob, density)| (1.0 - prob, density)),
        };
        probs[idx] = prob;
        dens[idx] = density;
    }
    let vars = table.vars().len();
    (
        table.prob(&probs[..vars]).clamp(0.0, 1.0),
        table.density(&probs[..vars], &dens[..vars]),
    )
}

/// The probability and density of the stored state of a register or latch. `prev` is its
/// state of the last pass, which the next-state function of an enable flop reads.
fn seq_state(
    model: &Model,
    acts: &[Activity],
    inst: u32,
    rec: &SeqRec,
    prev: Option<(f64, f64)>,
) -> (f64, f64) {
    let (p_data, d_data) = eval_table(model, acts, inst, &rec.next, prev);
    let (p_clk, d_clk) = eval_table(model, acts, inst, &rec.clk, prev);
    if rec.latch {
        (p_data, d_data * p_clk)
    } else {
        let capture = d_clk / 2.0;
        (p_data, d_data.min(2.0 * p_data * (1.0 - p_data) * capture))
    }
}

/// The activity of net `net` from the values of the last pass.
fn eval(model: &Model, acts: &[Activity], net: u32) -> Activity {
    let idx = net as usize;
    let cls = &model.class[idx];
    let source = if cls.is_clock {
        ActivitySource::Clock
    } else {
        ActivitySource::Propagated
    };
    match cls.kind {
        Kind::Fixed | Kind::Default => acts[idx],
        Kind::Comb => {
            let (prob, density) = eval_table(model, acts, cls.inst, model.table(cls), None);
            Activity {
                density,
                prob,
                source,
            }
        }
        Kind::Seq => {
            let table = model.table(cls);
            let own = (acts[idx].prob, acts[idx].density);
            let prev = match table.vars() {
                [FnVar::State(0)] => Some(own),
                [FnVar::State(_)] => Some((1.0 - own.0, own.1)),
                _ => None,
            };
            let Some(rec) = model.masters[cls.lc as usize].seq.as_ref() else {
                return acts[idx];
            };
            let state = seq_state(model, acts, cls.inst, rec, prev);
            let (prob, density) = eval_table(model, acts, cls.inst, table, Some(state));
            Activity {
                density,
                prob,
                source,
            }
        }
        Kind::Gate => {
            let Some(gate) = model.masters[cls.lc as usize].gate.as_ref() else {
                return acts[idx];
            };
            let clk = model.net_of(cls.inst, gate.clk);
            let en = model.net_of(cls.inst, gate.en);
            let p_en = if en == NONE {
                0.5
            } else {
                acts[en as usize].prob
            };
            let p_test = gate
                .test
                .map(|pin| model.net_of(cls.inst, pin))
                .filter(|&test| test != NONE)
                .map_or(0.0, |test| acts[test as usize].prob);
            let enabled = 1.0 - (1.0 - p_en) * (1.0 - p_test);
            let (d_clk, p_clk) = if clk == NONE {
                (0.0, 0.5)
            } else {
                (acts[clk as usize].density, acts[clk as usize].prob)
            };
            Activity {
                density: d_clk * enabled,
                prob: p_clk * enabled,
                source,
            }
        }
    }
}

fn change(old: &Activity, new: &Activity, dscale: f64) -> f64 {
    let dp = (old.prob - new.prob).abs();
    let dd = (old.density - new.density).abs() / (old.density + new.density + dscale);
    dp.max(dd)
}

/// The state of the passes: the activities and the largest change of the pass.
struct State {
    acts: Vec<Activity>,
    change: f64,
}

/// The activity of every net of the flat design of `timer`, from the clocks of its mode, the
/// defaults of the knobs, the user values and the cell functions.
///
/// The activities do not depend on the corner, only on the mode the timer is built for, so
/// there is no scenario argument.
///
/// # Errors
/// `PWR0009` for a user value that is not valid, `PWR0010` for a user net that is not in the
/// flat design, `PWR0011` for a design without a library set, and the errors of the job
/// (`KRN0003`, `KRN0004`).
#[allow(
    clippy::too_many_lines,
    reason = "setup, the passes and the notes of one run, in the order they happen"
)]
pub fn propagate(
    timer: &Timer,
    snap: &Snapshot,
    knobs: &PowerKnobs,
    user: &BTreeMap<NetId, Activity>,
    job: &Job,
) -> Result<(Activities, Vec<Diagnostic>), Diagnostic> {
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
    let mut min_period = f64::INFINITY;
    for c in &res.clocks {
        if c.period.is_finite() && c.period > 0.0 {
            min_period = min_period.min(c.period);
        } else if c.generated.is_none() {
            diags.push(Diagnostic::new(
                CLOCK_PERIOD,
                format!("clock {} has the period {} ps", c.name, c.period),
            ));
        }
    }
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
    let masters: Vec<MasterRec> = sc_kernel::map_range(libs.cell_count() as usize, |i| {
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
    let cell_vertices = sc_kernel::compact(nv, |v| {
        graph.is_live(id(v))
            && graph.vertex_src[v].0 < n_pins
            && timer.vertex_info(VertexId(id(v))).cell.is_some()
    });
    let pairs: Vec<(u32, (u16, u32))> = sc_kernel::map_range(cell_vertices.len(), |i| {
        let v = cell_vertices[i] as usize;
        let src = graph.vertex_src[v].0;
        let pin = timer.vertex_info(VertexId(id(v))).pin;
        (design.pins.inst.get(src).raw(), (pin, net_of_pin(src)))
    });
    drop(cell_vertices);
    let pins = sc_kernel::csr_from_pairs(design.insts.name.len() as usize, &pairs)?;
    drop(pairs);
    job.check()?;

    // User values.
    let mut fixed: BTreeMap<u32, Activity> = BTreeMap::new();
    for (&net, a) in user {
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
        fixed.insert(
            f,
            Activity {
                source: ActivitySource::User,
                ..*a
            },
        );
    }

    // Clock sources: the net of each source vertex.
    let mut clock_src: BTreeMap<u32, Activity> = BTreeMap::new();
    for &(v, id) in &res.clock_sources {
        let c = &res.clocks[id.0 as usize];
        let src = graph.vertex_src[v.0 as usize].0;
        let n = if src < n_pins {
            net_of_pin(src)
        } else {
            design
                .ports
                .net_of(sc_core::id::PortId::new(src - n_pins))
                .and_then(|n| timer.graph_net(n))
                .unwrap_or(NONE)
        };
        if n == NONE || !(c.period.is_finite() && c.period > 0.0) {
            continue;
        }
        let duty = if c.edges.len() >= 2 {
            ((c.edges[1] - c.edges[0]) / c.period).rem_euclid(1.0)
        } else {
            0.5
        };
        clock_src.entry(n).or_insert(Activity {
            density: 2000.0 / c.period,
            prob: if duty == 0.0 { 0.5 } else { duty },
            source: ActivitySource::Clock,
        });
    }
    let members = &timer.clock_net().members;

    // Kind, function and inputs of every net, one net at a time in parallel.
    let model0 = Model {
        class: Vec::new(),
        masters,
        pins,
    };
    let classify = |n: usize| -> Class {
        let dv = graph.nets.driver[n];
        let mut c = Class {
            kind: Kind::Default,
            is_clock: dv != NONE && members.contains(VertexId(dv)),
            why: 0,
            unconnected: 0,
            fan_in: 0,
            inst: NONE,
            lc: NONE,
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
                source: ActivitySource::Propagated,
            };
            return c;
        }
        if let Some(a) = clock_src.get(&id(n)) {
            c.kind = Kind::Fixed;
            c.act = *a;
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
            PinKind::OutPort | PinKind::CellIn => return c,
        }
        let src = graph.vertex_src[dv as usize].0;
        let Some(lc) = info.cell.filter(|_| src < n_pins) else {
            return c;
        };
        c.inst = design.pins.inst.get(src).raw();
        c.lc = lc.raw();
        c.pin = info.pin;
        let master = &model0.masters[lc.raw() as usize];
        if master.gate.as_ref().is_some_and(|gr| gr.out == info.pin) {
            c.kind = Kind::Gate;
            return c;
        }
        let table = match &master.pins[info.pin as usize] {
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
        if master.seq_bad {
            c.why = 1;
            return c;
        }
        c.kind = if master.seq.is_some() {
            Kind::Seq
        } else {
            Kind::Comb
        };
        for v in table.vars() {
            if let FnVar::Pin(k) = *v {
                if model0.net_of(c.inst, k) == NONE {
                    c.unconnected += 1;
                } else if c.kind == Kind::Comb {
                    c.fan_in += 1;
                }
            }
        }
        c
    };
    let class: Vec<Class> = sc_kernel::map_range(n_nets, classify);
    let mut model = model0;
    model.class = class;
    job.check()?;

    // The order: a combinational output waits for the nets its function reads.
    let offsets = sc_kernel::row_offsets(n_nets, |n| u32::from(model.class[n].fan_in))
        .ok_or_else(|| Diagnostic::new(NO_LIBRARY, "the design has too many cell inputs"))?;
    let arcs: Vec<(u32, u32)> = sc_kernel::fill_rows(&offsets, (0, 0), |n, row| {
        let c = &model.class[n];
        if c.fan_in == 0 {
            return;
        }
        let t = model.table(c);
        let mut k = 0;
        for v in t.vars() {
            if let FnVar::Pin(p) = *v {
                let inn = model.net_of(c.inst, p);
                if inn != NONE {
                    row[k] = (inn, id(n));
                    k += 1;
                }
            }
        }
    });
    let succ = sc_kernel::csr_from_pairs(n_nets, &arcs)?;
    drop(arcs);
    job.check()?;
    let mut lv = levels(n_nets, &succ, || job.check())?;
    drop(succ);
    // The nets on or behind a loop, which the waves do not reach.
    let loops: Vec<u32> = sc_kernel::compact(n_nets, |n| lv.level[n] == u32::MAX);
    // A net whose activity is set before the run does not change: it is not in a wave, so a
    // pass does not copy it.
    let steady = |n: usize| matches!(model.class[n].kind, Kind::Fixed | Kind::Default);
    let n_steady = sc_kernel::compact(n_nets, steady).len();
    lv.level = sc_kernel::map_range(n_nets, |n| if steady(n) { u32::MAX } else { lv.level[n] });
    lv.waves[0] -= u32::try_from(n_steady).unwrap_or(u32::MAX);
    let waves = Waves::new(&lv);
    let looped = loops.len();

    // The passes.
    let needs_passes = model
        .class
        .iter()
        .any(|c| matches!(c.kind, Kind::Seq | Kind::Gate));
    let max_passes = usize::try_from(knobs.max_passes).unwrap_or(1).max(1);
    let dscale = in_density.max(1e-9);
    let mut st = State {
        acts: model.class.iter().map(|c| c.act).collect(),
        change: 0.0,
    };
    let mut passes = 0;
    let mut settled = false;
    while passes < max_passes {
        passes += 1;
        st.change = 0.0;
        run_waves(
            &waves,
            &mut st,
            sc_kernel::TASK_COST,
            |_, v| model.cost(v),
            |s, chunk| -> Vec<Activity> {
                chunk.iter().map(|&n| eval(&model, &s.acts, n)).collect()
            },
            |s, chunk, out| {
                for (&n, a) in chunk.iter().zip(out) {
                    let c = change(&s.acts[n as usize], &a, dscale);
                    if c > s.change {
                        s.change = c;
                    }
                    s.acts[n as usize] = a;
                }
            },
        );
        job.check()?;
        if !needs_passes || st.change <= TOLERANCE {
            settled = true;
            break;
        }
    }
    if !settled {
        diags.push(Diagnostic::new(
            NOT_SETTLED,
            format!(
                "the activities of register outputs still changed by {:.4} after {passes} \
                 passes (power.max_passes)",
                st.change
            ),
        ));
    }
    let mut acts = st.acts;

    // Nets on a loop have no value from the passes.
    if looped > 0 {
        for &n in &loops {
            acts[n as usize] = default;
        }
        diags.push(Diagnostic::new(
            LOOP,
            format!(
                "{looped} nets are on a combinational loop or behind one and take the default \
                 activity"
            ),
        ));
    }
    let mut no_function = Tally::default();
    let mut too_many = Tally::default();
    let mut unconnected = 0_u64;
    for (a, c) in acts.iter_mut().zip(&model.class) {
        if c.kind == Kind::Default || (c.kind == Kind::Fixed && a.source == ActivitySource::Default)
        {
            a.source = ActivitySource::Default;
        }
        unconnected += u64::from(c.unconnected);
        let name = || model.masters[c.lc as usize].name.as_str();
        match c.why {
            1 => no_function.add(name()),
            2 => too_many.add(name()),
            _ => {}
        }
    }
    if no_function.n > 0 {
        diags.push(Diagnostic::new(
            NO_FUNCTION,
            format!(
                "{} output nets of cells without a function (first: {}) take the default \
                 activity",
                no_function.n,
                no_function.first.unwrap_or_default()
            ),
        ));
    }
    if too_many.n > 0 {
        diags.push(Diagnostic::new(
            TOO_MANY_VARS,
            format!(
                "{} output nets of cells with a function of more than {MAX_VARS} variables \
                 (first: {}) take the default activity",
                too_many.n,
                too_many.first.unwrap_or_default()
            ),
        ));
    }
    if unconnected > 0 {
        diags.push(Diagnostic::new(
            UNCONNECTED,
            format!(
                "{unconnected} function inputs of cells are not connected: probability 0.5, \
                 density 0"
            ),
        ));
    }
    let net_flat = sc_kernel::map_range(design.nets.len() as usize, |i| {
        timer.graph_net(NetId::new(id(i))).unwrap_or(NONE)
    });
    let out = Activities {
        flat: acts,
        net_flat,
    };
    let by = out.count();
    let total = out.flat.len().max(1);
    diags.push(Diagnostic::new(
        DEFAULTED,
        format!(
            "{} of {} nets ({:.1} percent) take a default activity (power.input_activity {} per \
             cycle of the fastest clock = {:.4} toggles per ns, power.input_duty {}); by source: \
             default {}, clock {}, propagated {}, user {}; {passes} pass(es); inputs are \
             independent",
            by[0],
            out.flat.len(),
            percent(by[0], total),
            knobs.input_activity,
            in_density,
            knobs.input_duty,
            by[0],
            by[1],
            by[2],
            by[3]
        ),
    ));
    Ok((out, diags))
}

/// A count of nets with the name of the first cell, for one note.
#[derive(Default)]
struct Tally {
    n: u64,
    first: Option<String>,
}

impl Tally {
    fn add(&mut self, cell: &str) {
        self.n += 1;
        if self.first.is_none() {
            self.first = Some(cell.to_owned());
        }
    }
}
