//! The graph of the replay: which nets are simulated, as which node, and why the others are not.
//!
//! A net is **simulated** when its value is known for every cycle of the trace: an input port
//! the trace holds, the output of a matched flop, the output of a combinational cell whose input
//! nets are all simulated, a constant. Every other net is in one class ([`NetClass`]) and is not
//! in the graph. The classes are counted with their first names in the report.
//!
//! The clock network (the nets that the clock port reaches through combinational cells and
//! clock gates; a flop, a latch or a macro ends it) is never simulated: the replay samples once
//! per cycle, which says nothing about a clock. The same holds for the nets that reach the clock
//! pin of a flop, a latch or a clock gate and are not driven from the sampling clock (the tree of
//! another clock, class `other_clock`).
//!
//! # Counts of the cells
//!
//! Besides the nets, for each instance of a cell with power data the replay counts what
//! [`sc_power::counted`] describes: in which cycles each leakage state held and each internal
//! power group applied. The counts are not nodes of the graph. A library cell has one program
//! (the parts of the cell merged, [`sc_power::counted::Program`]); an instance **counts** a part
//! when every value the part reads is known: a simulated net, the state of a matched flop or of
//! a clock gate, or a pulse (a net the sampling clock reaches through buffers and clock gates,
//! which has a tick row: 1 in each cycle in which the net pulses). Every other part is in a class
//! ([`PartClass`]) and takes the probability model of `sc_power`. After each block the graph is
//! evaluated, the programs of the counted instances run over the rows of the block in parallel by
//! cost, each task with a scratch of its own, and add to the counters of the instance
//! ([`crate::counted`]).
//!
//! # Pulses
//!
//! The clock port net has the tick row. A buffer passes the tick of its input. A latch-based
//! clock gate for rising-edge registers whose enable is simulated has the node `tick(clock) &
//! prev(enable)`: the gate pulses in a cycle when its clock does and its enable was 1 at the
//! sample before (the latch closes at the edge). Gates in a chain AND through. An inverter, a
//! clock mux or a divider leave the pulse nets: what they drive is a class.
//!
//! # Work
//!
//! Everything is built by rows in parallel, with the kernel's parallel placed build
//! (`sc_sim::Graph::placed`): the tables (drivers, readers, arcs), the clock sets (a parallel
//! search by frontier, `sc_kernel::reach`), the levels of the nets by waves (`sc_kernel::levels`),
//! the readiness of the nets of a wave, the pulse nets by rounds of gates, the numbers of the
//! nodes (an exclusive scan over the sizes of the functions), the level of every node (by waves
//! for the nets), the order of the nodes by level (the parallel stable sort), their slots, the
//! nodes of the graph, the counted parts and the classes. What stays serial is the loop over
//! waves and over the rounds of gates (two passes, one small task per wave), which is the depth
//! of the logic and not its size, and the merge of the parts of the folds in order (a few
//! additions per task).
//!
//! Memory: about 100 bytes per net for the tables of the plan ([`NET_BYTES`]) and 96 bytes per
//! node for the graph, the level, the order and the slot ([`NODE_BYTES`]), besides the values of
//! a block; for the counts about 5 bytes per part of every instance ([`PART_BYTES`]) and per
//! counted instance 20 bytes, 4 per variable of its program and 8 per counter. The bound is
//! known from the library and the instances before the graph is allocated (`Plan::new` takes
//! the check).

use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::library::{FnVar, Function, PinDirection};
use sc_kernel::{
    GRAIN, Levels, compact, csr_by_rows, csr_from_pairs, levels, map_range, min_into, reach,
    row_offsets, scatter, sort_by_key,
};
use sc_power::counted::{
    CellParts, Dag, Node, Op, PartKind, Program, Ref, Skip, Var, cell_parts, function_dag,
    gate_enable, plain_rising_clock,
};
use sc_sim::{BuildError, Edge, Graph, Id, Spec};

use crate::codes::{
    RPL0005, RPL0011, RPL0012, RPL0014, RPL0015, RPL0039, RPL0040, RPL0041, RPL0042, RPL0043,
    RPL0044, RPL0045, RPL0046, RPL0047, RPL0048, RPL0049,
};
use crate::mapping::FIRST;
use crate::netlist::{NONE, Netlist};

/// The bytes of the tables of the plan per net (an estimate, checked by the measure test).
pub const NET_BYTES: u64 = 100;

/// The bytes of the graph (24), the counts of a row (24) and, during the build, the level, the
/// order, the slot and the scatter of the slots per node, with the sources of the nodes.
pub const NODE_BYTES: u64 = 96;

/// The marker of a gated clock net in the node of its tick row: `GATE | instance`, numbered once
/// the gates are listed.
const GATE: u32 = 1 << 31;

/// The status of a part of the other kind of an instance (a pulse part off a pulse net, a pin
/// part of a buffer on one): it is no part of the instance.
const OTHER: u8 = u8::MAX;

/// The bytes the plan holds per part of every instance of a cell with power data: its status.
pub const PART_BYTES: u64 = 5;

/// The bytes of a counted instance besides its variables and counters: the instance, the mask,
/// the offsets of the slots and of the counters, and the cost.
pub const INST_BYTES: u64 = 4 + 8 + 4 + 4 + 4;

/// Why a net is or is not in the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NetClass {
    /// The value is known for every cycle: it is in the graph.
    Simulated,
    /// A net of the sampling clock network.
    Clock,
    /// A net that reaches a clock pin and is not driven from the sampling clock.
    OtherClock,
    /// An input port that no bit of the trace has the name of.
    UnmatchedPort,
    /// The output of a flop that no register of the trace is paired with.
    UnmatchedRegister,
    /// The output of a latch, a clock gate or a clock cell with no next state (not in the clock
    /// network).
    OtherSequential,
    /// The output of a combinational cell with an input pin on no net.
    OpenInput,
    /// The output of a combinational cell that reads a net that is not simulated.
    Propagated,
    /// The output of a combinational cell in a loop of combinational cells, or after one.
    Loop,
    /// The output of a cell with no function on that pin (a macro, a pad), or with a function
    /// that reads a state.
    NoFunction,
    /// The output of a three-state pin.
    ThreeState,
    /// A net with no driver that is no input port.
    Undriven,
    /// A net driven by more than one output pin, or by one and a port.
    MultiDriver,
}

impl NetClass {
    /// Every class, in report order.
    pub const ALL: [NetClass; 13] = [
        NetClass::Simulated,
        NetClass::Clock,
        NetClass::OtherClock,
        NetClass::UnmatchedPort,
        NetClass::UnmatchedRegister,
        NetClass::OtherSequential,
        NetClass::OpenInput,
        NetClass::Propagated,
        NetClass::Loop,
        NetClass::NoFunction,
        NetClass::ThreeState,
        NetClass::Undriven,
        NetClass::MultiDriver,
    ];

    /// The position of the class in [`NetClass::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        NetClass::ALL.iter().position(|x| *x == self).unwrap_or(0)
    }

    /// The name in a report.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            NetClass::Simulated => "simulated",
            NetClass::Clock => "clock",
            NetClass::OtherClock => "other_clock",
            NetClass::UnmatchedPort => "unmatched_port",
            NetClass::UnmatchedRegister => "unmatched_register",
            NetClass::OtherSequential => "other_sequential",
            NetClass::OpenInput => "open_input",
            NetClass::Propagated => "propagated",
            NetClass::Loop => "loop",
            NetClass::NoFunction => "no_function",
            NetClass::ThreeState => "three_state",
            NetClass::Undriven => "undriven",
            NetClass::MultiDriver => "multi_driver",
        }
    }

    /// What the class means, one line.
    #[must_use]
    pub fn about(self) -> &'static str {
        match self {
            NetClass::Simulated => "value known for every cycle",
            NetClass::Clock => "net of the sampling clock network",
            NetClass::OtherClock => {
                "net that reaches a clock pin and is not driven from the sampling clock"
            }
            NetClass::UnmatchedPort => "input port with no bit of the trace of that name",
            NetClass::UnmatchedRegister => "output of a flop with no register of the trace",
            NetClass::OtherSequential => "output of a latch or a clock cell, not a clock net",
            NetClass::OpenInput => "output of a cell with an input pin on no net",
            NetClass::Propagated => "output of a cell that reads a net that is not simulated",
            NetClass::Loop => "output of a cell in a loop of combinational cells, or after one",
            NetClass::NoFunction => "output of a cell with no usable function on that pin",
            NetClass::ThreeState => "output of a three-state pin",
            NetClass::Undriven => "no driver and no input port",
            NetClass::MultiDriver => "more than one driver",
        }
    }

    /// The diagnostic code of the class, `None` for the simulated nets.
    #[must_use]
    pub fn code(self) -> Option<sc_api::diag::Code> {
        Some(match self {
            NetClass::Simulated => return None,
            NetClass::Clock => RPL0039,
            NetClass::OtherClock => RPL0015,
            NetClass::UnmatchedPort => RPL0040,
            NetClass::UnmatchedRegister => RPL0041,
            NetClass::OtherSequential => RPL0042,
            NetClass::OpenInput => RPL0043,
            NetClass::Propagated => RPL0044,
            NetClass::Loop => RPL0045,
            NetClass::NoFunction => RPL0046,
            NetClass::ThreeState => RPL0047,
            NetClass::Undriven => RPL0048,
            NetClass::MultiDriver => RPL0049,
        })
    }
}

/// A class with its count and first names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fold {
    /// The members.
    pub count: u64,
    /// The first of them, by net position.
    pub first: Vec<u32>,
}

/// Why a part of a cell is not counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PartClass {
    /// The part reads the state of a flop that no register of the trace is paired with.
    State,
    /// The part reads the state of a latch, or of a clock gate whose enable the replay does not
    /// follow.
    Latch,
    /// The part reads a pin that is on no net, or on a net that is not simulated.
    Pin,
    /// The part reads a clock pin whose net carries no pulse (a net of another clock, a clock
    /// that an inverter, a mux or a divider drives, or a gate with an enable that is not
    /// simulated), or the cell has no plain rising clock.
    Clock,
    /// The part reads a clock pin that is on no net.
    NoClock,
    /// A condition or function the counts do not read (more than 12 variables or related
    /// pins, or more than 64 parts).
    TooLarge,
    /// An inout pin.
    Inout,
}

impl PartClass {
    /// Every class, in report order.
    pub const ALL: [PartClass; 7] = [
        PartClass::State,
        PartClass::Latch,
        PartClass::Pin,
        PartClass::Clock,
        PartClass::NoClock,
        PartClass::TooLarge,
        PartClass::Inout,
    ];

    /// The position of the class in [`PartClass::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        PartClass::ALL.iter().position(|x| *x == self).unwrap_or(0)
    }

    /// The name in a report.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PartClass::State => "state",
            PartClass::Latch => "latch",
            PartClass::Pin => "pin",
            PartClass::Clock => "clock",
            PartClass::NoClock => "no_clock",
            PartClass::TooLarge => "too_large",
            PartClass::Inout => "inout",
        }
    }

    /// What the class means, one line.
    #[must_use]
    pub fn about(self) -> &'static str {
        match self {
            PartClass::State => "reads the state of a flop with no register in the trace",
            PartClass::Latch => {
                "reads the state of a latch or of a clock gate whose enable is not followed"
            }
            PartClass::Pin => "reads a pin on no net or on a net that is not simulated",
            PartClass::Clock => {
                "reads a clock pin whose net carries no pulse, or has no plain rising clock"
            }
            PartClass::NoClock => "reads a clock pin that is on no net",
            PartClass::TooLarge => "is larger than the counts read",
            PartClass::Inout => "is an inout pin",
        }
    }

    /// The diagnostic code of the class.
    #[must_use]
    pub fn code(self) -> sc_api::diag::Code {
        match self {
            PartClass::State => crate::codes::RPL0050,
            PartClass::Latch => crate::codes::RPL0057,
            PartClass::Pin => crate::codes::RPL0051,
            PartClass::Clock => crate::codes::RPL0052,
            PartClass::NoClock => crate::codes::RPL0058,
            PartClass::TooLarge => crate::codes::RPL0053,
            PartClass::Inout => crate::codes::RPL0054,
        }
    }

    /// The class of a part status of the plan (1 for the first class).
    fn of_status(st: u8) -> Option<PartClass> {
        PartClass::ALL.get(usize::from(st).checked_sub(1)?).copied()
    }
}

/// How the value of an output pin is computed.
#[derive(Clone, Debug)]
pub(crate) enum Calc {
    /// The value of the variable itself: no node.
    Alias(Var),
    /// One table node over the variables, in order.
    Table(u64, Vec<Var>),
    /// The operations of a graph (an and-inverter graph, a table of more than 6 variables, a
    /// complement).
    Ops(Dag),
}

impl OutFn {
    /// Whether the output can be computed: it is no three-state pin and every pin its function
    /// names is on a simulated net (`known` says so for a pin of the cell).
    fn ready(&self, known: &dyn Fn(u16) -> bool) -> bool {
        !self.three_state && self.pins.iter().all(|&p| known(p))
    }
}

impl Calc {
    /// The nodes the function takes.
    fn size(&self) -> usize {
        match self {
            Calc::Alias(_) => 0,
            Calc::Table(..) => 1,
            Calc::Ops(d) => d.ops.len(),
        }
    }
}

/// One output pin of a cell: its function and the pins it reads.
#[derive(Clone, Debug)]
pub(crate) struct OutFn {
    pub pin: u16,
    /// The pins the function names, also when it cannot be read.
    pub pins: Vec<u16>,
    /// How it is computed, `None` when the function is not well formed or too large for it.
    pub calc: Option<Calc>,
    pub three_state: bool,
}

/// What a library cell does in the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Combinational: the outputs are functions of the pins.
    Comb,
    /// A flop: the outputs are functions of its state.
    Flop,
    /// A latch, a clock gate, a clock cell with no next state.
    OtherSeq,
}

pub(crate) struct CellFn {
    pub kind: Kind,
    pub outs: Vec<OutFn>,
    /// The clock pin of a clock gate.
    pub gate_clock: Option<u16>,
    /// The pins of the clock (a flop), the enable (a latch) or the clock (a gate).
    pub clk: Vec<u16>,
    /// The input pin of a buffer: a combinational cell with one output that is its input.
    pub buffer: Option<u16>,
    /// What the replay counts for the cell.
    pub parts: CellParts,
    /// A clock gate the pulses follow: the output pin, and the enable as a graph over pins.
    pub gate: Option<(u16, Dag)>,
}

fn pin_vars(f: &Function) -> impl Iterator<Item = u16> + '_ {
    let vars: &[FnVar] = match f {
        Function::TruthTable { vars, .. } => vars,
        Function::Aig(a) => &a.vars,
    };
    vars.iter().filter_map(|v| match v {
        FnVar::Pin(p) => Some(*p),
        FnVar::State(_) => None,
    })
}

/// How the function `f` of the pins of `m` is computed.
fn calc_of(m: &sc_db::library::Master, f: &Function) -> Option<Calc> {
    if let Function::TruthTable { vars, bits } = f {
        let plain: Option<Vec<Var>> = vars
            .iter()
            .map(|v| match *v {
                FnVar::Pin(p) => Some(Var::Pin(p)),
                FnVar::State(0) => Some(Var::State),
                FnVar::State(_) => None,
            })
            .collect();
        if let (Some(vs), true) = (plain, vars.len() <= sc_sim::MAX_TABLE_INPUTS) {
            let rows = 1_u32 << vs.len();
            let tt = if rows >= 64 {
                *bits
            } else {
                bits & ((1_u64 << rows) - 1)
            };
            return Some(match vs.as_slice() {
                [v] if tt == 0b10 => Calc::Alias(*v),
                _ => Calc::Table(tt, vs),
            });
        }
    }
    function_dag(m, f).map(Calc::Ops)
}

fn cell_fn(libs: &sc_db::LibSet, lc: LibCellId, counts: bool) -> CellFn {
    let m = libs.master(lc);
    let kind = match m.seq.as_ref() {
        None => Kind::Comb,
        Some(_) if crate::netlist::is_flop(m) => Kind::Flop,
        Some(_) => Kind::OtherSeq,
    };
    let mut outs = Vec::new();
    for (i, p) in m.pins.iter().enumerate() {
        if p.direction != PinDirection::Output
            || matches!(
                p.use_,
                sc_db::library::PinUse::Power | sc_db::library::PinUse::Ground
            )
        {
            continue;
        }
        let pin = u16::try_from(i).unwrap_or(u16::MAX);
        let Some(f) = &p.function else {
            continue;
        };
        let vars: &[FnVar] = match f {
            Function::TruthTable { vars, .. } => vars,
            Function::Aig(a) => &a.vars,
        };
        // A combinational output reads pins; a flop output reads the state (`IQ` or `IQN`).
        let ok = match kind {
            Kind::Comb => vars.iter().all(|v| matches!(v, FnVar::Pin(_))),
            Kind::Flop => vars.iter().all(|v| matches!(v, FnVar::State(0 | 1))),
            Kind::OtherSeq => false,
        };
        if kind == Kind::OtherSeq || !ok {
            continue;
        }
        outs.push(OutFn {
            pin,
            pins: pin_vars(f).collect(),
            calc: calc_of(m, f),
            three_state: p.three_state.is_some(),
        });
    }
    let gate_clock = m
        .seq
        .as_ref()
        .and_then(|s| s.clock_gate.as_ref())
        .map(|g| g.clock);
    let mut clk: Vec<u16> = Vec::new();
    if let Some(s) = m.seq.as_ref() {
        if let Some(g) = gate_clock {
            clk.push(g);
        }
        for f in [&s.clocked_on, &s.clocked_on_also].into_iter().flatten() {
            clk.extend(pin_vars(f));
        }
        clk.sort_unstable();
        clk.dedup();
    }
    let buffer = match (kind, outs.as_slice()) {
        (Kind::Comb, [o]) => match &o.calc {
            Some(Calc::Alias(Var::Pin(p))) => Some(*p),
            _ => None,
        },
        _ => None,
    };
    let gate = (kind == Kind::OtherSeq && plain_rising_clock(m))
        .then(|| {
            let g = m.seq.as_ref()?.clock_gate.as_ref()?;
            Some((g.out, function_dag(m, &gate_enable(m)?)?))
        })
        .flatten();
    CellFn {
        kind,
        outs,
        gate_clock,
        clk,
        buffer,
        parts: if counts {
            cell_parts(m)
        } else {
            CellParts::default()
        },
        gate,
    }
}

/// The trace bits the replay takes its inputs from.
#[derive(Clone, Debug, Default)]
pub struct Matches {
    /// Matched flops: the position in [`Netlist::flops`] and the trace bit.
    pub flops: Vec<(u32, u32)>,
    /// Matched ports: the position in [`Netlist::ports`] and the trace bit.
    pub ports: Vec<(u32, u32)>,
    /// Make no counts of the cells (the graph holds the nets only).
    pub no_counts: bool,
}

/// The sizes the plan knows before it allocates the graph, for the memory check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sizes {
    /// The nodes of the graph.
    pub nodes: u64,
    /// The bytes of the counts: the statuses of the parts, and the counted instances with their
    /// slots and counters.
    pub count_bytes: u64,
    /// The most operations in the program of a counted instance.
    pub max_ops: u64,
}

/// The counted parts of the cells: which instances, which parts, where the values they read are,
/// and where their counters are; and the parts that are not counted.
#[derive(Debug, Default)]
pub struct CellPlan {
    /// The counted instances (positions in [`Netlist::insts`]), ascending.
    pub inst: Vec<u32>,
    /// The library cell of each counted instance.
    pub lc: Vec<u32>,
    /// The counted parts of each: bit `k` is part `k` of its library cell.
    pub mask: Vec<u64>,
    /// The first variable slot of each counted instance in `slots`, and the length at the end.
    pub slot_off: Vec<u32>,
    /// The row of each variable of the program of the cell of each instance: the zero row for a
    /// variable no counted part reads.
    pub slots: Vec<u32>,
    /// The first counter of each counted instance, and the number of counters at the end.
    pub cnt_off: Vec<u32>,
    /// The prefix sums of the cost of each counted instance (the operations of its program).
    pub cost: Vec<u32>,
    /// The parts that are not counted, by class in [`PartClass::ALL`] order: the count and the
    /// first instances (each once) as positions in [`Netlist::insts`].
    pub folds: Vec<Fold>,
    /// The parts of the other kind of an instance on a pulse net or off it (the pulse parts of a
    /// buffer on no pulse net, the normal pin parts of one on a pulse net): not parts of it.
    pub other_kind: u64,
}

impl CellPlan {
    /// The parts of cells with power data, counted or not.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.mask
            .iter()
            .map(|m| u64::from(m.count_ones()))
            .sum::<u64>()
            + self.folds.iter().map(|f| f.count).sum::<u64>()
    }

    /// The counted parts.
    #[must_use]
    pub fn counted(&self) -> u64 {
        self.mask.iter().map(|m| u64::from(m.count_ones())).sum()
    }
}

/// The graph, and the class of every net.
pub struct Plan {
    /// The graph of the simulated nets and the pulses.
    pub graph: Graph,
    /// The slot of each net by position, [`NONE`] for a net that is not simulated.
    pub slot: Vec<u32>,
    /// The class of each net by position.
    pub class: Vec<NetClass>,
    /// The inputs: the slot and the trace bit, sorted by trace bit.
    pub inputs: Vec<(u32, u32)>,
    /// The count and the first nets of each class, in [`NetClass::ALL`] order.
    pub folds: Vec<Fold>,
    /// The outputs of matched flops whose pin has a function over the state.
    pub flop_outputs: u64,
    /// The matched flops whose clock pin the sampling clock does not reach: the count and the
    /// first as positions in [`Netlist::insts`].
    pub flop_clock_miss: Fold,
    /// The counts of the cells.
    pub counted: CellPlan,
    /// What the replay counts for each library cell, by library cell.
    pub cell_parts: Vec<CellParts>,
    /// The program of each library cell, by library cell.
    pub programs: Vec<Program>,
    /// The key of each library cell and the layout of its parts, by library cell.
    pub keys: Vec<u64>,
    /// The slot of the row that is 1 in every cycle but the first of the run: the change of a
    /// clock pin.
    pub tick: u32,
    /// The slot of the tick row of each net by position (1 in each cycle the net pulses), [`NONE`]
    /// for a net that carries no pulse.
    pub pulse_slot: Vec<u32>,
    /// The nets that carry a pulse (the clock port and what buffers and clock gates carry).
    pub pulse_nets: u64,
    /// The clock gates whose gated clock has a pulse row.
    pub gates: u64,
    /// The sizes the memory check saw.
    pub sizes: Sizes,
}

fn err(e: BuildError) -> Diagnostic {
    Diagnostic::new(RPL0005, format!("the graph of the replay is refused: {e}"))
}

fn bad_function(what: &str) -> Diagnostic {
    Diagnostic::new(
        RPL0011,
        format!("a function of the library cannot be read as a graph: {what}"),
    )
}

/// Whether bit `i` of a bitset of words is set.
fn bit(words: &[u64], i: usize) -> bool {
    words[i / 64] >> (i % 64) & 1 == 1
}

/// The classes counted in parallel: chunks of [`GRAIN`] nets each count and keep their first
/// names, merged in chunk order (so the first names are the lowest positions).
fn fold(class: &[NetClass]) -> Vec<Fold> {
    fold_rows(class.len(), NetClass::ALL.len(), |i, emit| {
        emit(class[i].index(), u32::try_from(i).unwrap_or(NONE));
    })
}

/// The parts of `n` instances counted in parallel: `per(i)` is the number of parts of each class
/// of instance `i`; chunks of [`GRAIN`] instances count and keep the first names (each instance
/// once), merged in order.
fn fold_parts(n: usize, per: impl Fn(usize) -> [u32; PartClass::ALL.len()] + Sync) -> Vec<Fold> {
    let classes = PartClass::ALL.len();
    let parts: Vec<Vec<Fold>> = map_range(n.div_ceil(GRAIN), |c| {
        let mut out = vec![Fold::default(); classes];
        for i in c * GRAIN..((c + 1) * GRAIN).min(n) {
            for (k, &m) in per(i).iter().enumerate() {
                if m > 0 {
                    out[k].count += u64::from(m);
                    if out[k].first.len() < FIRST {
                        out[k].first.push(u32::try_from(i).unwrap_or(NONE));
                    }
                }
            }
        }
        out
    });
    let mut out = vec![Fold::default(); classes];
    for p in parts {
        for (o, f) in out.iter_mut().zip(p) {
            o.count += f.count;
            let room = FIRST.saturating_sub(o.first.len());
            o.first.extend(f.first.into_iter().take(room));
        }
    }
    out
}

/// The sum of `f(i)` over `n` rows, in parallel.
fn par_count(n: usize, f: impl Fn(usize) -> u64 + Sync) -> u64 {
    map_range(n.div_ceil(GRAIN), |c| {
        (c * GRAIN..((c + 1) * GRAIN).min(n)).map(&f).sum::<u64>()
    })
    .into_iter()
    .sum()
}

/// The classes of `n` rows counted in parallel: `f(row, emit)` calls `emit(class, name)` for each
/// thing of the row; chunks of [`GRAIN`] rows count and keep the first names, merged in order.
fn fold_rows(
    n: usize,
    classes: usize,
    f: impl Fn(usize, &mut dyn FnMut(usize, u32)) + Sync,
) -> Vec<Fold> {
    let parts: Vec<Vec<Fold>> = map_range(n.div_ceil(GRAIN), |c| {
        let mut out = vec![Fold::default(); classes];
        for i in c * GRAIN..((c + 1) * GRAIN).min(n) {
            f(i, &mut |k, name| {
                let e = &mut out[k];
                e.count += 1;
                if e.first.len() < FIRST {
                    e.first.push(name);
                }
            });
        }
        out
    });
    let mut out = vec![Fold::default(); classes];
    for p in parts {
        for (o, f) in out.iter_mut().zip(p) {
            o.count += f.count;
            let room = FIRST.saturating_sub(o.first.len());
            o.first.extend(f.first.into_iter().take(room));
        }
    }
    out
}

/// The kernel level of every operation of `dag`, written at `base` of `lvl`, and the id of the
/// node of each variable by `var`.
fn levels_of(dag: &Dag, base: usize, lvl: &[AtomicU32], var: &dyn Fn(Var) -> u32) {
    let at = |r: Ref| -> u32 {
        match r.node() {
            Node::Zero => 0,
            Node::Var(i) => lvl
                .get(var(dag.vars[i]) as usize)
                .map_or(0, |l| l.load(Ordering::Relaxed)),
            Node::Op(j) => lvl[base + j].load(Ordering::Relaxed),
        }
    };
    for (j, op) in dag.ops.iter().enumerate() {
        let l = match *op {
            Op::And(a, b) | Op::Xor(a, b) => at(a).max(at(b)),
            Op::Mux(s, a, b) => at(s).max(at(a)).max(at(b)),
            Op::Prev(a) => at(a),
        };
        lvl[base + j].store(l + 1, Ordering::Relaxed);
    }
}

/// The id of the node of `r`: 0 for the zero row, the id of its variable, or `base + operation`.
fn node_id(r: Ref, dag: &Dag, base: usize, var: &dyn Fn(Var) -> u32) -> u32 {
    match r.node() {
        Node::Zero => 0,
        Node::Var(i) => var(dag.vars[i]),
        Node::Op(j) => u32::try_from(base + j).unwrap_or(NONE),
    }
}

/// The slot of a node, `0` (the zero row) for one that has none, which sets `missing`: a fanin
/// with no slot is a fault of the replay (`RPL0012`), never a silent zero row.
fn slot_or_zero(slot: &[u32], id: u32, missing: &std::sync::atomic::AtomicBool) -> u32 {
    match slot.get(id as usize).copied() {
        Some(s) if s != NONE => s,
        _ => {
            missing.store(true, Ordering::Relaxed);
            0
        }
    }
}

/// The kernel node of operation `op` of a graph: its fanins are edges to the slots of the nodes
/// `id` gives.
fn spec_of(
    op: Op,
    id: &dyn Fn(Ref) -> u32,
    slot: &[u32],
    missing: &std::sync::atomic::AtomicBool,
) -> Spec {
    let e = |r: Ref| {
        let s = slot_or_zero(slot, id(r), missing);
        Edge::new(Id::of_slot(s as usize), r.inv())
    };
    match op {
        Op::And(a, b) => Spec::And(e(a), e(b)),
        Op::Xor(a, b) => Spec::Xor(e(a), e(b)),
        Op::Mux(s, a, b) => Spec::Mux(e(s), e(a), e(b)),
        Op::Prev(a) => Spec::Prev(e(a)),
    }
}

impl Plan {
    /// Builds the graph.
    ///
    /// # Errors
    /// `RPL0014` for a clock that is no input port of the top module, `RPL0005` for a graph the
    /// kernel refuses, `RPL0011` for a function that is not well formed, `RPL0012` for a broken
    /// internal rule.
    #[allow(
        clippy::too_many_lines,
        reason = "the tables, the clock sets, the order, the numbers and the classes of one graph, in order"
    )]
    pub fn new(
        nl: &Netlist<'_>,
        clock: &str,
        matches: &Matches,
        check: &dyn Fn(Sizes) -> Result<(), Diagnostic>,
    ) -> Result<Plan, Diagnostic> {
        let n_nets = nl.nets.len();
        let n_inst = nl.insts.len();
        let clock_nets = nl.clock_nets(clock)?;
        let cells: Vec<CellFn> = map_range(nl.libs.cell_count() as usize, |i| {
            cell_fn(
                nl.libs,
                LibCellId::new(u32::try_from(i).unwrap_or(0)),
                !matches.no_counts,
            )
        });
        let cell = |k: usize| &cells[nl.insts[k].lc.index()];
        let k32 = |k: usize| u32::try_from(k).unwrap_or(NONE);

        // Drivers: the output pins on a net, by net.
        let out_pins = |k: usize| {
            nl.outputs(k)
                .filter(move |&o| nl.pins(k)[o] != NONE)
                .map(move |o| (nl.pins(k)[o], u16::try_from(o).unwrap_or(u16::MAX)))
        };
        let outs = csr_by_rows(
            n_inst,
            (0u32, (0u32, 0u16)),
            |k| u32::try_from(out_pins(k).count()).unwrap_or(u32::MAX),
            |k, row| {
                for (slot, (n, pin)) in row.iter_mut().zip(out_pins(k)) {
                    *slot = (n, (k32(k), pin));
                }
            },
        )
        .ok_or_else(too_many)?;
        let drivers = csr_from_pairs(n_nets, &outs.items)?;
        drop(outs);
        // Readers: the input pins on a net, by net.
        let in_pins = |k: usize| {
            let m = nl.master(k);
            nl.pins(k)
                .iter()
                .enumerate()
                .filter(move |&(i, &n)| n != NONE && m.pins[i].direction != PinDirection::Output)
                .map(|(i, &n)| (n, u16::try_from(i).unwrap_or(u16::MAX)))
        };
        let ins = csr_by_rows(
            n_inst,
            (0u32, (0u32, 0u16)),
            |k| u32::try_from(in_pins(k).count()).unwrap_or(u32::MAX),
            |k, row| {
                for (slot, (n, pin)) in row.iter_mut().zip(in_pins(k)) {
                    *slot = (n, (k32(k), pin));
                }
            },
        )
        .ok_or_else(too_many)?;
        let reads = csr_from_pairs(n_nets, &ins.items)?;
        drop(ins);
        let ndriv = |n: usize| drivers.row(n).len();
        let driver = |n: usize| drivers.row(n).last().copied();
        let input_port: Vec<bool> = {
            let m = min_into(n_nets, NONE, nl.ports.len(), |i| {
                let p = &nl.ports[i];
                (p.input && p.net != NONE).then_some((p.net, 0))
            });
            map_range(n_nets, |n| m[n] == 0)
        };

        // The nets the pulse search starts from (the clock port nets).
        let seeds = clock_nets.clone();

        // The clock network from the sampling clock, and the nets that reach a clock pin.
        let fwd = reach(n_nets, clock_nets, |n, visit| {
            for &(k, p) in reads.row(n as usize) {
                let c = cell(k as usize);
                let through = match c.kind {
                    Kind::Comb => true,
                    Kind::OtherSeq => c.gate_clock == Some(p),
                    Kind::Flop => false,
                };
                if through {
                    for o in nl.outputs(k as usize) {
                        let m = nl.pins(k as usize)[o];
                        if m != NONE {
                            visit(m);
                        }
                    }
                }
            }
        });
        let is_clock = |n: usize| bit(&fwd, n);
        let clk_seeds: Vec<u32> = {
            let per = csr_by_rows(
                n_inst,
                0u32,
                |k| {
                    u32::try_from(
                        cell(k)
                            .clk
                            .iter()
                            .filter(|&&p| nl.pins(k)[usize::from(p)] != NONE)
                            .count(),
                    )
                    .unwrap_or(u32::MAX)
                },
                |k, row| {
                    let pins = nl.pins(k);
                    let it = cell(k).clk.iter().filter_map(|&p| {
                        let n = pins[usize::from(p)];
                        (n != NONE).then_some(n)
                    });
                    for (slot, n) in row.iter_mut().zip(it) {
                        *slot = n;
                    }
                },
            )
            .ok_or_else(too_many)?;
            // Distinct nets: many flops share one clock net.
            let mark = min_into(n_nets, NONE, per.items.len(), |i| Some((per.items[i], 0)));
            compact(n_nets, |n| mark[n] == 0)
        };
        let back = reach(n_nets, clk_seeds, |n, visit| {
            let n = n as usize;
            if ndriv(n) != 1 {
                return;
            }
            let Some((k, _)) = driver(n) else { return };
            let c = cell(k as usize);
            let pins = nl.pins(k as usize);
            match c.kind {
                Kind::Comb => {
                    let m = nl.master(k as usize);
                    for (i, &q) in pins.iter().enumerate() {
                        if q != NONE && m.pins[i].direction != PinDirection::Output {
                            visit(q);
                        }
                    }
                }
                Kind::OtherSeq => {
                    if let Some(g) = c.gate_clock {
                        let q = pins[usize::from(g)];
                        if q != NONE {
                            visit(q);
                        }
                    }
                }
                Kind::Flop => {}
            }
        });
        let other_clock = |n: usize| bit(&back, n) && !is_clock(n);
        let blocked: Vec<bool> = map_range(n_nets, |n| {
            is_clock(n) || other_clock(n) || ndriv(n) > 1 || (ndriv(n) == 1 && input_port[n])
        });
        // Matched flops whose clock the sampling clock does not reach.
        let miss: Vec<u32> = {
            let hit = map_range(matches.flops.len(), |i| {
                let k = nl.flops[matches.flops[i].0 as usize] as usize;
                let pins = nl.pins(k);
                let clk = &cell(k).clk;
                clk.is_empty()
                    || clk.iter().any(|&p| {
                        let n = pins[usize::from(p)];
                        n == NONE || !is_clock(n as usize)
                    })
            });
            compact(hit.len(), |i| hit[i])
        };
        let flop_clock_miss = Fold {
            count: miss.len() as u64,
            first: miss
                .iter()
                .take(FIRST)
                .map(|&i| nl.flops[matches.flops[i as usize].0 as usize])
                .collect(),
        };

        // The sources: the zero row (id 0), the row of the clock changes (id 1), then the input
        // ports and the states of matched flops in the order of their trace bits, so that the
        // rows of the inputs are consecutive in that order (the parallel copy of a block).
        let (np, nf) = (matches.ports.len(), matches.flops.len());
        let mut order: Vec<(u32, u8, u32)> = map_range(np + nf, |i| {
            if i < np {
                (matches.ports[i].1, 0, k32(i))
            } else {
                (matches.flops[i - np].1, 1, k32(i - np))
            }
        });
        sort_by_key(&mut order, |&x| x);
        let port_net = |idx: u32| -> Option<u32> {
            let p = &nl.ports[matches.ports[idx as usize].0 as usize];
            (p.input && p.net != NONE && !blocked[p.net as usize]).then_some(p.net)
        };
        // The first entry of a net owns it.
        let owner = min_into(n_nets, NONE, order.len(), |i| {
            let (_, kind, idx) = order[i];
            if kind == 0 {
                port_net(idx).map(|n| (n, k32(i)))
            } else {
                None
            }
        });
        let is_input = |i: usize| {
            let (_, kind, idx) = order[i];
            kind == 1 || port_net(idx).is_some_and(|n| owner[n as usize] == k32(i))
        };
        let inpos = compact(order.len(), is_input);
        let n_in = inpos.len();
        let inputs_id: Vec<(u32, u32)> =
            map_range(n_in, |j| (k32(2 + j), order[inpos[j] as usize].0));
        let net_id: Vec<AtomicU32> = map_range(n_nets, |_| AtomicU32::new(NONE));
        let state_of: Vec<AtomicU32> = map_range(n_inst, |_| AtomicU32::new(NONE));
        let _: Vec<()> = map_range(n_in, |j| {
            let (_, kind, idx) = order[inpos[j] as usize];
            let id = k32(2 + j);
            if kind == 0 {
                if let Some(n) = port_net(idx) {
                    net_id[n as usize].store(id, Ordering::Relaxed);
                }
            } else {
                let k = nl.flops[matches.flops[idx as usize].0 as usize];
                state_of[k as usize].store(id, Ordering::Relaxed);
            }
        });
        drop(order);
        let state = |k: usize| state_of[k].load(Ordering::Relaxed);

        // How each net is known: 1 an input port, 2 the output of a matched flop, 3 the output of
        // a combinational cell, 0 not simulated.
        let func = |n: usize| -> Option<(usize, &OutFn)> {
            let (k, pin) = driver(n)?;
            if ndriv(n) != 1 {
                return None;
            }
            cell(k as usize)
                .outs
                .iter()
                .find(|o| o.pin == pin)
                .map(|o| (k as usize, o))
        };
        let how: Vec<AtomicU8> = map_range(n_nets, |n| {
            let flop_out = !blocked[n]
                && func(n).is_some_and(|(k, o)| {
                    cell(k).kind == Kind::Flop && state(k) != NONE && !o.three_state
                });
            AtomicU8::new(if owner[n] != NONE {
                1
            } else if flop_out {
                2
            } else {
                0
            })
        });
        drop(owner);

        // The levels of the arcs from an input net of a combinational output to the net it
        // drives.
        let comb_fn = |n: usize| -> Option<(usize, &OutFn)> {
            func(n).filter(|&(k, _)| cell(k).kind == Kind::Comb)
        };
        let arcs_of = |k: usize| {
            let c = cell(k);
            let pins = nl.pins(k);
            let comb = c.kind == Kind::Comb;
            c.outs
                .iter()
                .filter(move |_| comb)
                .filter(|o| pins[usize::from(o.pin)] != NONE)
                .flat_map(move |o| {
                    let out = pins[usize::from(o.pin)];
                    o.pins
                        .iter()
                        .filter(move |&&p| pins[usize::from(p)] != NONE)
                        .map(move |&p| (pins[usize::from(p)], out))
                })
        };
        let arcs = csr_by_rows(
            n_inst,
            (0u32, 0u32),
            |k| u32::try_from(arcs_of(k).count()).unwrap_or(u32::MAX),
            |k, row| {
                for (slot, a) in row.iter_mut().zip(arcs_of(k)) {
                    *slot = a;
                }
            },
        )
        .ok_or_else(too_many)?;
        let succ = csr_from_pairs::<u32>(n_nets, &arcs.items)?;
        drop(arcs);
        let Levels { level, waves } = levels(n_nets, &succ, || Ok(()))?;
        drop(succ);
        let on_levels = compact(n_nets, |n| level[n] != u32::MAX && comb_fn(n).is_some());
        let by_level = csr_from_pairs(
            waves.len(),
            &map_range(on_levels.len(), |i| {
                (level[on_levels[i] as usize], on_levels[i])
            }),
        )?;
        drop(on_levels);
        // First pass over the waves: which nets are ready (not blocked, every pin the function
        // reads on a simulated net).
        let known = |n: u32| n != NONE && how[n as usize].load(Ordering::Relaxed) != 0;
        for l in 0..waves.len() {
            let row = by_level.row(l);
            let _: Vec<()> = map_range(row.len(), |i| {
                let m = row[i] as usize;
                if blocked[m] {
                    return;
                }
                let Some((k, o)) = comb_fn(m) else {
                    return;
                };
                let pins = nl.pins(k);
                if o.ready(&|p| known(pins[usize::from(p)])) {
                    how[m].store(3, Ordering::Relaxed);
                }
            });
        }
        let how: Vec<u8> = map_range(n_nets, |n| how[n].load(Ordering::Relaxed));

        // The pulse nets: the clock port, what a buffer carries, and the output of a clock gate
        // whose enable is simulated, found by rounds of one hop (a net has one driver, so it is
        // found once). `pulse[n]` is the round, `pulse_id[n]` the node of its tick row (for the
        // output of a clock gate `GATE | instance`, numbered below).
        let gate_ok = |k: usize| -> bool {
            let c = cell(k);
            let Some((_, d)) = c.gate.as_ref() else {
                return false;
            };
            let pins = nl.pins(k);
            c.gate_clock.is_some_and(|g| pins[usize::from(g)] != NONE)
                && d.vars.iter().all(|v| match *v {
                    Var::Pin(p) => known(pins[usize::from(p)]),
                    _ => false,
                })
        };
        let pulse: Vec<AtomicU32> = map_range(n_nets, |_| AtomicU32::new(NONE));
        let pulse_id: Vec<AtomicU32> = map_range(n_nets, |_| AtomicU32::new(NONE));
        let mut frontier: Vec<u32> = seeds;
        for &n in &frontier {
            pulse[n as usize].store(0, Ordering::Relaxed);
            pulse_id[n as usize].store(1, Ordering::Relaxed);
        }
        let mut round = 0_u32;
        while !frontier.is_empty() {
            round += 1;
            let _: Vec<()> = map_range(frontier.len(), |i| {
                let n = frontier[i] as usize;
                let id = pulse_id[n].load(Ordering::Relaxed);
                for &(k, p) in reads.row(n) {
                    let k = k as usize;
                    let c = cell(k);
                    let pins = nl.pins(k);
                    let found = |m: u32, nid: u32| {
                        if m != NONE
                            && ndriv(m as usize) == 1
                            && !input_port[m as usize]
                            && pulse[m as usize]
                                .compare_exchange(NONE, round, Ordering::Relaxed, Ordering::Relaxed)
                                .is_ok()
                        {
                            pulse_id[m as usize].store(nid, Ordering::Relaxed);
                        }
                    };
                    match c.kind {
                        Kind::Comb if c.buffer == Some(p) => {
                            for o in nl.outputs(k) {
                                found(pins[o], id);
                            }
                        }
                        Kind::OtherSeq if c.gate_clock == Some(p) && gate_ok(k) => {
                            if let Some((out, _)) = c.gate.as_ref() {
                                found(pins[usize::from(*out)], GATE | k32(k));
                            }
                        }
                        _ => {}
                    }
                }
            });
            frontier = compact(n_nets, |n| pulse[n].load(Ordering::Relaxed) == round)
                .into_iter()
                .collect();
        }
        let pulse: Vec<u32> = map_range(n_nets, |n| pulse[n].load(Ordering::Relaxed));
        let pulse_id: Vec<u32> = map_range(n_nets, |n| pulse_id[n].load(Ordering::Relaxed));
        let is_pulse = |n: u32| n != NONE && pulse[n as usize] != NONE;
        let gates: Vec<u32> = compact(n_inst, |k| {
            gate_ok(k) && is_pulse(nl.pins(k)[usize::from(cell(k).gate_clock.unwrap_or(0))])
        });
        let gate_dags: Vec<&Dag> = gates
            .iter()
            .filter_map(|&k| cell(k as usize).gate.as_ref().map(|g| &g.1))
            .collect();
        let gate_dag = |j: usize| -> &Dag { gate_dags[j] };
        let tbase = row_offsets(gates.len(), |j| {
            u32::try_from(gate_dag(j).ops.len() + 2).unwrap_or(0)
        })
        .ok_or_else(too_many)?;
        let pulse_nets = pulse.iter().filter(|&&r| r != NONE).count() as u64;

        // The counts: a part is counted when everything it reads is known. A buffer or inverter
        // on a pulse net has its pulse parts, any other instance its pin parts.
        let pulse_inst = |k: usize| {
            cell(k)
                .parts
                .pulse
                .is_some_and(|a| is_pulse(nl.pins(k)[usize::from(a)]))
        };
        let part_status = |k: usize, part: &sc_power::counted::Part, on_pulse: bool| -> u8 {
            match part.kind {
                PartKind::Pulse(_) if !on_pulse => return OTHER,
                PartKind::Pin(_) if on_pulse => return OTHER,
                _ => {}
            }
            let pins = nl.pins(k);
            let c = cell(k);
            // The class of the part is the lowest class of the values it cannot read, so it
            // does not depend on the order in which the part names them.
            let mut worst = 0_u8;
            for v in &part.dag.vars {
                let st = match *v {
                    Var::Pin(p) => u8::from(!known(pins[usize::from(p)])) * 3,
                    Var::State => {
                        let ok = match c.kind {
                            Kind::Flop => state(k) != NONE,
                            _ => gates.binary_search(&k32(k)).is_ok(),
                        };
                        match (ok, c.kind == Kind::Flop) {
                            (true, _) => 0,
                            (false, true) => 1,
                            (false, false) => 2,
                        }
                    }
                    Var::Tick(p) => {
                        let n = pins[usize::from(p)];
                        if n == NONE {
                            5
                        } else {
                            u8::from(!is_pulse(n)) * 4
                        }
                    }
                };
                if st != 0 && (worst == 0 || st < worst) {
                    worst = st;
                }
            }
            worst
        };
        let pstat = csr_by_rows(
            n_inst,
            0u8,
            |k| u32::try_from(cell(k).parts.parts.len()).unwrap_or(u32::MAX),
            |k, row| {
                let on_pulse = pulse_inst(k);
                for (r, part) in row.iter_mut().zip(&cell(k).parts.parts) {
                    *r = part_status(k, part, on_pulse);
                }
            },
        )
        .ok_or_else(too_many)?;
        let mask_of = |k: usize| -> u64 {
            pstat
                .row(k)
                .iter()
                .enumerate()
                .filter(|&(_, &st)| st == 0)
                .fold(0, |m, (i, _)| m | 1 << i)
        };
        let counted = compact(n_inst, |k| mask_of(k) != 0);
        let n_c = counted.len();
        let programs: Vec<Program> = map_range(cells.len(), |i| cells[i].parts.program());
        let keys: Vec<u64> = map_range(cells.len(), |i| {
            cells[i].parts.key(
                &nl.libs
                    .master(LibCellId::new(u32::try_from(i).unwrap_or(0)))
                    .name,
            )
        });
        let prog_of = |k: usize| &programs[nl.insts[k].lc.index()];
        let items_of = |k: usize, mask: u64| -> usize {
            let p = prog_of(k);
            (0..p.part_outs.len())
                .filter(|&i| mask >> i & 1 == 1)
                .map(|i| p.item_start[i + 1] - p.item_start[i])
                .sum()
        };
        let per = |f: &(dyn Fn(usize) -> u64 + Sync)| -> u64 {
            map_range(n_c.div_ceil(GRAIN), |c| {
                (c * GRAIN..((c + 1) * GRAIN).min(n_c)).map(f).sum::<u64>()
            })
            .into_iter()
            .sum()
        };
        let inst_bytes = per(&|j| {
            let k = counted[j] as usize;
            INST_BYTES + 4 * prog_of(k).dag.vars.len() as u64 + 8 * items_of(k, mask_of(k)) as u64
        });
        let max_ops = map_range(n_c.div_ceil(GRAIN), |c| {
            (c * GRAIN..((c + 1) * GRAIN).min(n_c))
                .map(|j| prog_of(counted[j] as usize).dag.ops.len() as u64)
                .max()
                .unwrap_or(0)
        })
        .into_iter()
        .max()
        .unwrap_or(0);

        // The functions: one item for each net a cell computes, then the numbers of the nodes.
        let fnets = compact(n_nets, |n| how[n] >= 2);
        let bad = compact(fnets.len(), |i| {
            func(fnets[i] as usize).is_some_and(|(_, o)| o.calc.is_none())
        });
        if let Some(&i) = bad.first() {
            return Err(bad_function(&format!(
                "the function of the pin that drives `{}` names a node that does not exist yet, \
                 has an output that names no node, or has more variables than a table holds and \
                 is no and-inverter graph",
                nl.net_name(fnets[i as usize] as usize)
            )));
        }
        let calc_of_net = |n: usize| func(n).and_then(|(k, o)| o.calc.as_ref().map(|c| (k, c)));
        let fbase = row_offsets(fnets.len(), |i| {
            calc_of_net(fnets[i] as usize).map_or(0, |(_, c)| u32::try_from(c.size()).unwrap_or(0))
        })
        .ok_or_else(too_many)?;
        let fpos = scatter(n_nets, NONE, fnets.len(), |i| Some((fnets[i], k32(i))));
        let off_f = 2 + n_in;
        let off_t = off_f + fbase[fnets.len()] as usize;
        let total = off_t + tbase[gates.len()] as usize;
        if total >= 1 << 30 {
            return Err(err(BuildError::TooManyNodes));
        }
        // The memory is checked here, before the graph and its temporaries are allocated.
        let sizes = Sizes {
            nodes: total as u64,
            count_bytes: PART_BYTES * pstat.items.len() as u64 + inst_bytes,
            max_ops,
        };
        check(sizes)?;
        let lvl: Vec<AtomicU32> = map_range(total, |_| AtomicU32::new(0));

        // The level and the node of every function, the flop outputs first, then the waves.
        let tick_node = |n: u32| -> u32 {
            let v = pulse_id[n as usize];
            if v & GATE != 0 && v != NONE {
                let k = v & !GATE;
                gates.binary_search(&k).map_or(NONE, |j| {
                    u32::try_from(off_t + tbase[j] as usize + gate_dag(j).ops.len() + 1)
                        .unwrap_or(NONE)
                })
            } else {
                v
            }
        };
        let gate_state = |k: usize| -> u32 {
            gates.binary_search(&k32(k)).map_or(NONE, |j| {
                let d = gate_dag(j);
                let base = off_t + tbase[j] as usize;
                let pins = nl.pins(k);
                let var = |v: Var| match v {
                    Var::Pin(p) => net_id[pins[usize::from(p)] as usize].load(Ordering::Relaxed),
                    _ => NONE,
                };
                node_id(d.outs[0], d, base, &var)
            })
        };
        let var_id = |k: usize, v: Var| -> u32 {
            match v {
                Var::Pin(p) => {
                    let n = nl.pins(k)[usize::from(p)];
                    if n == NONE {
                        NONE
                    } else {
                        net_id[n as usize].load(Ordering::Relaxed)
                    }
                }
                Var::State => match state(k) {
                    NONE => gate_state(k),
                    s => s,
                },
                Var::Tick(p) => {
                    let n = nl.pins(k)[usize::from(p)];
                    if n == NONE || !is_pulse(n) {
                        NONE
                    } else {
                        tick_node(n)
                    }
                }
            }
        };
        let level_of = |id: u32| {
            lvl.get(id as usize)
                .map_or(0, |l| l.load(Ordering::Relaxed))
        };
        let do_net = |n: usize| {
            let (Some((k, calc)), i) = (calc_of_net(n), fpos[n]) else {
                return;
            };
            let base = off_f + fbase[i as usize] as usize;
            let var = |v: Var| var_id(k, v);
            match calc {
                Calc::Alias(v) => net_id[n].store(var(*v), Ordering::Relaxed),
                Calc::Table(_, vs) => {
                    let l = vs.iter().map(|&v| level_of(var(v))).max().unwrap_or(0);
                    lvl[base].store(l + 1, Ordering::Relaxed);
                    net_id[n].store(k32(base), Ordering::Relaxed);
                }
                Calc::Ops(d) => {
                    levels_of(d, base, &lvl, &var);
                    net_id[n].store(node_id(d.outs[0], d, base, &var), Ordering::Relaxed);
                }
            }
        };
        let _: Vec<()> = map_range(fnets.len(), |i| {
            let n = fnets[i] as usize;
            if how[n] == 2 {
                do_net(n);
            }
        });
        for l in 0..waves.len() {
            let row = by_level.row(l);
            let _: Vec<()> = map_range(row.len(), |i| {
                let m = row[i] as usize;
                if how[m] == 3 {
                    do_net(m);
                }
            });
        }
        drop(by_level);
        // Every simulated net has a node now: a function that reads a net with none is a fault.
        let broken = compact(n_nets, |n| {
            how[n] != 0 && net_id[n].load(Ordering::Relaxed) == NONE
        });
        if let Some(&n) = broken.first() {
            return Err(Diagnostic::new(
                RPL0012,
                format!(
                    "the net `{}` is simulated and has no node, so a cell that reads it has no \
                     input to read",
                    nl.net_name(n as usize)
                ),
            ));
        }
        // The pulse nodes of the clock gates, round by round (a gate reads the pulse of its
        // clock, which a gate of an earlier round makes).
        let by_round = csr_from_pairs(
            round as usize + 1,
            &map_range(gates.len(), |j| {
                let k = gates[j] as usize;
                let clock = nl.pins(k)[usize::from(cell(k).gate_clock.unwrap_or(0))];
                (pulse[clock as usize], k32(j))
            }),
        )?;
        for r in 0..by_round.rows() {
            let row = by_round.row(r);
            let _: Vec<()> = map_range(row.len(), |i| {
                let j = row[i] as usize;
                let k = gates[j] as usize;
                let d = gate_dag(j);
                let base = off_t + tbase[j] as usize;
                let pins = nl.pins(k);
                let var = |v: Var| match v {
                    Var::Pin(p) => net_id[pins[usize::from(p)] as usize].load(Ordering::Relaxed),
                    _ => NONE,
                };
                levels_of(d, base, &lvl, &var);
                let en = level_of(node_id(d.outs[0], d, base, &var));
                let at = base + d.ops.len();
                lvl[at].store(en + 1, Ordering::Relaxed);
                let clock = pins[usize::from(cell(k).gate_clock.unwrap_or(0))];
                let t = level_of(tick_node(clock));
                lvl[at + 1].store(t.max(en + 1) + 1, Ordering::Relaxed);
            });
        }

        // The order of the nodes by level (stable, so by number inside a level), and their slots.
        let lv: Vec<u32> = map_range(total, |i| lvl[i].load(Ordering::Relaxed));
        drop(lvl);
        let depth = sc_kernel::tree_reduce(
            &lv,
            GRAIN,
            |c| c.iter().copied().max().unwrap_or(0),
            u32::max,
        )
        .unwrap_or(0) as usize
            + 1;
        // A stable counting sort by level (the numbers inside a level stay in order).
        let by_level_ids = csr_from_pairs(depth, &map_range(total, |c| (lv[c], k32(c))))?;
        drop(lv);
        let counts: Vec<u32> = by_level_ids
            .offsets
            .windows(2)
            .map(|w| w[1] - w[0])
            .collect();
        let by_slot: Vec<u32> = by_level_ids.items;
        let slot_of = scatter(total, NONE, total, |s| Some((by_slot[s], k32(s))));
        let missing = std::sync::atomic::AtomicBool::new(false);
        let slot_edge = |id: u32| {
            Edge::new(
                Id::of_slot(slot_or_zero(&slot_of, id, &missing) as usize),
                false,
            )
        };
        let node = |c: usize| -> Spec {
            let c = by_slot[c] as usize;
            if c == 0 {
                return Spec::Zero;
            }
            if c < off_f {
                return Spec::Input;
            }
            if c < off_t {
                let i = fbase[..fnets.len()].partition_point(|&b| b as usize <= c - off_f) - 1;
                let n = fnets[i] as usize;
                let Some((k, calc)) = calc_of_net(n) else {
                    return Spec::Zero;
                };
                let base = off_f + fbase[i] as usize;
                let var = |v: Var| var_id(k, v);
                return match calc {
                    Calc::Alias(_) => Spec::Zero,
                    Calc::Table(tt, vs) => {
                        let edges: Vec<Edge> = vs.iter().map(|&v| slot_edge(var(v))).collect();
                        Spec::table(*tt, &edges)
                    }
                    Calc::Ops(d) => spec_of(
                        d.ops[c - base],
                        &|r| node_id(r, d, base, &var),
                        &slot_of,
                        &missing,
                    ),
                };
            }
            let j = tbase[..gates.len()].partition_point(|&b| b as usize <= c - off_t) - 1;
            let k = gates[j] as usize;
            let d = gate_dag(j);
            let base = off_t + tbase[j] as usize;
            let pins = nl.pins(k);
            let var = |v: Var| match v {
                Var::Pin(p) => net_id[pins[usize::from(p)] as usize].load(Ordering::Relaxed),
                _ => NONE,
            };
            let local = c - base;
            if local < d.ops.len() {
                return spec_of(
                    d.ops[local],
                    &|r| node_id(r, d, base, &var),
                    &slot_of,
                    &missing,
                );
            }
            let en = d.outs[0];
            if local == d.ops.len() {
                let s = slot_or_zero(&slot_of, node_id(en, d, base, &var), &missing);
                return Spec::Prev(Edge::new(Id::of_slot(s as usize), en.inv()));
            }
            let clock = pins[usize::from(cell(k).gate_clock.unwrap_or(0))];
            Spec::And(slot_edge(tick_node(clock)), slot_edge(k32(c - 1)))
        };
        let graph = Graph::placed(&counts, node).map_err(err)?;
        if missing.load(Ordering::Relaxed) {
            return Err(Diagnostic::new(
                RPL0012,
                "a node of the graph reads a node that has no slot, so the graph would read a \
                 zero row for it"
                    .to_owned(),
            ));
        }

        let slot: Vec<u32> = map_range(n_nets, |n| {
            let id = net_id[n].load(Ordering::Relaxed);
            if how[n] == 0 || id == NONE {
                NONE
            } else {
                slot_of[id as usize]
            }
        });
        let inputs: Vec<(u32, u32)> =
            map_range(n_in, |j| (slot_of[inputs_id[j].0 as usize], inputs_id[j].1));
        // The counted instances: their parts, the rows of the variables of their programs and
        // their counters.
        let pulse_slot: Vec<u32> = map_range(n_nets, |n| {
            let id = tick_node(k32(n));
            if is_pulse(k32(n)) && id != NONE {
                slot_of[id as usize]
            } else {
                NONE
            }
        });
        let zero = slot_of[0];
        let slots = csr_by_rows(
            n_c,
            0u32,
            |j| u32::try_from(prog_of(counted[j] as usize).dag.vars.len()).unwrap_or(0),
            |j, row| {
                let k = counted[j] as usize;
                for (r, &v) in row.iter_mut().zip(&prog_of(k).dag.vars) {
                    let id = var_id(k, v);
                    *r = if id == NONE {
                        zero
                    } else {
                        slot_of[id as usize]
                    };
                }
            },
        )
        .ok_or_else(too_many)?;
        let cnt_off = row_offsets(n_c, |j| {
            let k = counted[j] as usize;
            u32::try_from(items_of(k, mask_of(k))).unwrap_or(u32::MAX)
        })
        .ok_or_else(too_many)?;
        let cost = row_offsets(n_c, |j| {
            let p = prog_of(counted[j] as usize);
            u32::try_from(p.dag.ops.len() + p.dag.outs.len() + 1).unwrap_or(u32::MAX)
        })
        .ok_or_else(too_many)?;
        let part_folds = fold_parts(n_inst, |k| {
            let mut n = [0_u32; PartClass::ALL.len()];
            for &st in pstat.row(k) {
                if let Some(c) = PartClass::of_status(st) {
                    n[c.index()] += 1;
                }
            }
            for (_, s) in &cell(k).parts.skipped {
                let c = match s {
                    Skip::TooLarge => PartClass::TooLarge,
                    Skip::Inout => PartClass::Inout,
                    Skip::Clock => PartClass::Clock,
                };
                n[c.index()] += 1;
            }
            n
        });
        let other_kind = par_count(n_inst, |k| {
            pstat
                .row(k)
                .iter()
                .map(|&st| u64::from(st == OTHER))
                .sum::<u64>()
        });
        let counted_plan = CellPlan {
            mask: map_range(n_c, |j| mask_of(counted[j] as usize)),
            lc: map_range(n_c, |j| {
                u32::try_from(nl.insts[counted[j] as usize].lc.index()).unwrap_or(NONE)
            }),
            inst: counted,
            slot_off: slots.offsets,
            slots: slots.items,
            cnt_off,
            cost,
            folds: part_folds,
            other_kind,
        };

        // The classes: the cause for a net that is not simulated.
        let class: Vec<NetClass> = map_range(n_nets, |n| {
            if how[n] != 0 {
                return NetClass::Simulated;
            }
            if is_clock(n) {
                return NetClass::Clock;
            }
            if other_clock(n) {
                return NetClass::OtherClock;
            }
            if ndriv(n) > 1 || (ndriv(n) == 1 && input_port[n]) {
                return NetClass::MultiDriver;
            }
            let Some((k, pin)) = driver(n) else {
                return if input_port[n] {
                    NetClass::UnmatchedPort
                } else {
                    NetClass::Undriven
                };
            };
            let c = cell(k as usize);
            let o = c.outs.iter().find(|o| o.pin == pin);
            match c.kind {
                Kind::Comb => match o {
                    None => NetClass::NoFunction,
                    Some(o) if o.three_state => NetClass::ThreeState,
                    Some(o) => {
                        let pins = nl.pins(k as usize);
                        let open = o.pins.iter().any(|&p| pins[usize::from(p)] == NONE);
                        if open {
                            NetClass::OpenInput
                        } else if level[n] == u32::MAX {
                            NetClass::Loop
                        } else {
                            NetClass::Propagated
                        }
                    }
                },
                Kind::Flop => match o {
                    None => NetClass::NoFunction,
                    Some(o) if o.three_state => NetClass::ThreeState,
                    Some(_) => NetClass::UnmatchedRegister,
                },
                Kind::OtherSeq => NetClass::OtherSequential,
            }
        });
        let folds = fold(&class);
        let flop_outputs = fnets.iter().filter(|&&n| how[n as usize] == 2).count() as u64;
        let cell_parts: Vec<CellParts> = cells.into_iter().map(|c| c.parts).collect();
        Ok(Plan {
            graph,
            slot,
            class,
            inputs,
            folds,
            flop_outputs,
            flop_clock_miss,
            counted: counted_plan,
            cell_parts,
            programs,
            keys,
            tick: slot_of[1],
            pulse_slot,
            pulse_nets,
            gates: gates.len() as u64,
            sizes,
        })
    }

    /// The diagnostics of the net classes, one per non-empty class, in the order of the codes,
    /// and for the matched flops whose clock the sampling clock does not reach.
    #[must_use]
    pub fn diagnostics(&self, nl: &Netlist<'_>) -> Vec<Diagnostic> {
        let mut out: Vec<(String, Diagnostic)> = Vec::new();
        let names = |f: &Fold, name: &dyn Fn(u32) -> String| {
            f.first
                .iter()
                .map(|&n| name(n))
                .collect::<Vec<_>>()
                .join(", ")
        };
        for (c, f) in NetClass::ALL.iter().zip(&self.folds) {
            let Some(code) = c.code().filter(|_| f.count > 0) else {
                continue;
            };
            out.push((
                code.as_str().to_owned(),
                Diagnostic::new(
                    code,
                    format!(
                        "{} nets are in the class `{}` ({}), which is not simulated; the first: {}",
                        f.count,
                        c.name(),
                        c.about(),
                        names(f, &|n| nl.net_name(n as usize))
                    ),
                ),
            ));
        }
        if self.flop_clock_miss.count > 0 {
            out.push((
                crate::codes::RPL0016.as_str().to_owned(),
                Diagnostic::new(
                    crate::codes::RPL0016,
                    format!(
                        "{} matched flops are not clocked by the sampling clock, so their value per \
                         cycle of that clock is the register's only if both clocks are the same; \
                         the first: {}",
                        self.flop_clock_miss.count,
                        names(&self.flop_clock_miss, &|k| nl.inst_name(k as usize))
                    ),
                ),
            ));
        }
        for (c, f) in PartClass::ALL.iter().zip(&self.counted.folds) {
            if f.count == 0 {
                continue;
            }
            out.push((
                c.code().as_str().to_owned(),
                Diagnostic::new(
                    c.code(),
                    format!(
                        "{} parts of cells (the leakage states or the internal power of a pin) \
                         are not counted: each {}; they take the probability model; the first \
                         instances: {}",
                        f.count,
                        c.about(),
                        names(f, &|k| nl.inst_name(k as usize))
                    ),
                ),
            ));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out.into_iter().map(|(_, d)| d).collect()
    }
}

fn too_many() -> Diagnostic {
    Diagnostic::new(
        RPL0005,
        "the pins of the netlist do not fit 32 bit offsets".to_owned(),
    )
}

/// The error for a clock that is no input port.
pub(crate) fn no_clock_port(clock: &str) -> Diagnostic {
    Diagnostic::new(
        RPL0014,
        format!(
            "`{clock}` is no input port of the top module, so no net is the clock network; the \
             clock is the name of the clock port of the top module"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A net is ready when every pin its function names is on a simulated net: also for a
    /// function the replay cannot read, so such a function is an error only for a net the replay
    /// would simulate, and a class for one that reads a net it does not simulate.
    #[test]
    fn an_unreadable_function_is_ready_when_the_pins_it_names_are_known() {
        let f = OutFn {
            pin: 7,
            pins: vec![3, 1],
            calc: None,
            three_state: false,
        };
        assert!(f.ready(&|_| true));
        assert!(
            !f.ready(&|p| p != 1),
            "pin 1 is on a net that is not simulated"
        );
        assert!(!f.ready(&|_| false));
        let t = OutFn {
            three_state: true,
            ..f
        };
        assert!(!t.ready(&|_| true), "a three-state output is never ready");
    }

    #[test]
    fn a_fanin_with_no_slot_is_marked_so_that_the_plan_stops_with_a_fault() {
        use std::sync::atomic::AtomicBool;
        let missing = AtomicBool::new(false);
        // A node that is none, and a node past the slots: both are no slot.
        let e = spec_of(
            Op::And(Ref::FALSE, Ref::TRUE),
            &|r| if r == Ref::FALSE { 0 } else { NONE },
            &[7, 8],
            &missing,
        );
        assert!(matches!(e, Spec::And(..)));
        assert!(
            missing.load(Ordering::Relaxed),
            "the missing slot is recorded"
        );
        let ok = AtomicBool::new(false);
        let _ = spec_of(
            Op::And(Ref::FALSE, Ref::TRUE),
            &|r| u32::from(r == Ref::TRUE),
            &[7, 8],
            &ok,
        );
        assert!(!ok.load(Ordering::Relaxed), "slots that exist are no fault");
    }
}
