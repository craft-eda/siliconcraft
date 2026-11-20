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
//! Besides the nets the graph holds, for each instance of a cell with power data, the counts of
//! [`sc_power::counted`]: the nodes that say in which cycles each leakage state held and each
//! internal power group applied. A part of an instance is **counted** when every value it reads
//! is known: a simulated net, the state of a matched flop, or a clock pin that changes in every
//! cycle (a net the sampling clock reaches through buffers only). Every other part is in a class
//! ([`PartClass`]) and takes the probability model of `sc_power`.
//!
//! # Work
//!
//! Everything is built by rows in parallel, with the kernel's parallel placed build
//! (`sc_sim::Graph::placed`): the tables (drivers, readers, arcs), the clock sets (a parallel
//! search by frontier, `sc_kernel::reach`), the levels of the nets by waves (`sc_kernel::levels`),
//! the readiness of the nets of a wave, the numbers of the nodes (an exclusive scan over the
//! sizes of the functions), the level of every node (by waves for the nets, then one pass for
//! the counts), the order of the nodes by level (the parallel stable sort), their slots, the
//! nodes of the graph and the classes. What stays serial is the loop over waves (two passes, one
//! small task per wave), which is the depth of the logic and not its size, and the merge of the
//! parts of the folds in order (a few additions per task).
//!
//! Memory: about 100 bytes per net for the tables of the plan ([`NET_BYTES`]) and 96 bytes per
//! node for the graph, the counts, the level, the order and the slot ([`NODE_BYTES`]), besides
//! the values of a block.

use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::library::{FnVar, Function, PinDirection};
use sc_kernel::{
    GRAIN, Levels, compact, csr_by_rows, csr_from_pairs, levels, map_range, min_into, reach,
    row_offsets, scatter, sort_by_key,
};
use sc_power::counted::{CellParts, Dag, Node, Op, Ref, Skip, Var, cell_parts, function_dag};
use sc_sim::{BuildError, Edge, Graph, Id, Spec};

use crate::codes::{
    RPL0005, RPL0011, RPL0012, RPL0014, RPL0015, RPL0039, RPL0040, RPL0041, RPL0042, RPL0043,
    RPL0044, RPL0045, RPL0046, RPL0047, RPL0048, RPL0049,
};
use crate::mapping::FIRST;
use crate::netlist::{NONE, Netlist};

/// The bytes of the tables of the plan per net (an estimate, checked by the measure test).
pub const NET_BYTES: u64 = 100;

/// The bytes of the graph, the counts, the level, the order and the slot per node.
pub const NODE_BYTES: u64 = 96;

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
    /// The part reads the state of a flop that no register of the trace is paired with, or of a
    /// cell that is no flop.
    State,
    /// The part reads a pin that is on no net, or on a net that is not simulated.
    Pin,
    /// The part reads a clock pin whose net does not change in every cycle (a gated or inverted
    /// clock).
    Clock,
    /// A condition or function the counts do not read (more than 12 variables).
    TooLarge,
    /// An inout pin.
    Inout,
}

impl PartClass {
    /// Every class, in report order.
    pub const ALL: [PartClass; 5] = [
        PartClass::State,
        PartClass::Pin,
        PartClass::Clock,
        PartClass::TooLarge,
        PartClass::Inout,
    ];

    /// The name in a report.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PartClass::State => "state",
            PartClass::Pin => "pin",
            PartClass::Clock => "clock",
            PartClass::TooLarge => "too_large",
            PartClass::Inout => "inout",
        }
    }

    /// What the class means, one line.
    #[must_use]
    pub fn about(self) -> &'static str {
        match self {
            PartClass::State => "reads the state of a flop with no register in the trace",
            PartClass::Pin => "reads a pin on no net or on a net that is not simulated",
            PartClass::Clock => "reads a clock pin that is gated or inverted",
            PartClass::TooLarge => "has a condition of more than 12 variables",
            PartClass::Inout => "is an inout pin",
        }
    }

    /// The diagnostic code of the class.
    #[must_use]
    pub fn code(self) -> sc_api::diag::Code {
        match self {
            PartClass::State => crate::codes::RPL0050,
            PartClass::Pin => crate::codes::RPL0051,
            PartClass::Clock => crate::codes::RPL0052,
            PartClass::TooLarge => crate::codes::RPL0053,
            PartClass::Inout => crate::codes::RPL0054,
        }
    }
}

/// One output pin of a cell: its function as a graph and the pins it reads.
#[derive(Clone, Debug)]
pub(crate) struct OutFn {
    pub pin: u16,
    /// The pins the function reads.
    pub pins: Vec<u16>,
    /// The graph of the function, `None` when it is not well formed or too large for it.
    pub dag: Option<Dag>,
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
        // A combinational output reads pins; a flop output reads the state.
        let ok = match kind {
            Kind::Comb => vars.iter().all(|v| matches!(v, FnVar::Pin(_))),
            Kind::Flop => vars.iter().all(|v| matches!(v, FnVar::State(_))),
            Kind::OtherSeq => false,
        };
        if kind == Kind::OtherSeq || !ok {
            continue;
        }
        let dag = function_dag(m, f);
        let pins = dag
            .iter()
            .flat_map(|d| d.vars.iter())
            .filter_map(|v| match v {
                Var::Pin(p) => Some(*p),
                Var::State | Var::Tick(_) => None,
            })
            .collect();
        outs.push(OutFn {
            pin,
            pins,
            dag,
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
        (Kind::Comb, [o]) => {
            o.dag
                .as_ref()
                .and_then(|d| match (d.ops.is_empty(), d.outs.as_slice()) {
                    (true, [out]) if out.node() == Node::Var(0) && !out.inv() => {
                        match d.vars.as_slice() {
                            [Var::Pin(p)] => Some(*p),
                            _ => None,
                        }
                    }
                    _ => None,
                })
        }
        _ => None,
    };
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

/// The counted parts of the cells: where their counts are in the graph, and the parts that are
/// not counted.
#[derive(Debug, Default)]
pub struct PartPlan {
    /// The instance (position in [`Netlist::insts`]) of each counted part, ascending.
    pub inst: Vec<u32>,
    /// The part of the cell of each counted part (an index of `CellParts::parts`).
    pub part: Vec<u16>,
    /// The first entry of each counted part in `slots`, and the length at the end.
    pub off: Vec<u32>,
    /// The slot of each count, in the order of the items of the part.
    pub slots: Vec<u32>,
    /// The parts that are not counted, by class in [`PartClass::ALL`] order: the count and the
    /// first instances as positions in [`Netlist::insts`].
    pub folds: Vec<Fold>,
}

impl PartPlan {
    /// The parts of cells with power data, counted or not.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.inst.len() as u64 + self.folds.iter().map(|f| f.count).sum::<u64>()
    }
}

/// The graph, and the class of every net.
pub struct Plan {
    /// The graph of the simulated nets and the counts.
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
    pub parts: PartPlan,
    /// What the replay counts for each library cell, by library cell.
    pub cells: Vec<CellParts>,
    /// The slot of the row that is 1 in every cycle but the first of the run: the change of a
    /// clock pin.
    pub tick: u32,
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

/// The kernel node of operation `op` of a graph: its fanins are edges to the slots of the nodes
/// `id` gives.
fn spec_of(op: Op, id: &dyn Fn(Ref) -> u32, slot: &[u32]) -> Spec {
    let e = |r: Ref| {
        let s = slot.get(id(r) as usize).copied().unwrap_or(0);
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
    pub fn new(nl: &Netlist<'_>, clock: &str, matches: &Matches) -> Result<Plan, Diagnostic> {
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

        // The nets that change in every cycle: the clock port and what buffers carry it.
        let ticking = reach(n_nets, clock_nets.clone(), |n, visit| {
            for &(k, p) in reads.row(n as usize) {
                let c = cell(k as usize);
                if c.kind == Kind::Comb && c.buffer == Some(p) {
                    for o in nl.outputs(k as usize) {
                        let m = nl.pins(k as usize)[o];
                        if m != NONE {
                            visit(m);
                        }
                    }
                }
            }
        });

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
                if !o.three_state && o.pins.iter().all(|&p| known(pins[usize::from(p)])) {
                    how[m].store(3, Ordering::Relaxed);
                }
            });
        }
        let how: Vec<u8> = map_range(n_nets, |n| how[n].load(Ordering::Relaxed));

        // The functions: one item for each net a cell computes, then the numbers of the nodes.
        let fnets = compact(n_nets, |n| how[n] >= 2);
        let bad = compact(fnets.len(), |i| {
            func(fnets[i] as usize).is_some_and(|(_, o)| o.dag.is_none())
        });
        if let Some(&i) = bad.first() {
            return Err(bad_function(&format!(
                "the function of the pin that drives `{}` has more than 6 table variables, or an \
                 and-node or output that names a node that does not exist yet",
                nl.net_name(fnets[i as usize] as usize)
            )));
        }
        let dag_of = |n: usize| func(n).and_then(|(k, o)| o.dag.as_ref().map(|d| (k, d)));
        let fbase = row_offsets(fnets.len(), |i| {
            dag_of(fnets[i] as usize).map_or(0, |(_, d)| u32::try_from(d.ops.len()).unwrap_or(0))
        })
        .ok_or_else(too_many)?;
        let fpos = scatter(n_nets, NONE, fnets.len(), |i| Some((fnets[i], k32(i))));
        // The counts: a part is counted when everything it reads is known.
        let part_status = |k: usize, d: &Dag| -> u8 {
            let pins = nl.pins(k);
            for v in &d.vars {
                match *v {
                    Var::Pin(p) => {
                        if !known(pins[usize::from(p)]) {
                            return 2;
                        }
                    }
                    Var::State => {
                        if state(k) == NONE {
                            return 1;
                        }
                    }
                    Var::Tick(p) => {
                        let n = pins[usize::from(p)];
                        if n == NONE || !bit(&ticking, n as usize) {
                            return 3;
                        }
                    }
                }
            }
            0
        };
        let pstat = csr_by_rows(
            n_inst,
            0u8,
            |k| u32::try_from(cell(k).parts.parts.len()).unwrap_or(u32::MAX),
            |k, row| {
                for (r, part) in row.iter_mut().zip(&cell(k).parts.parts) {
                    *r = part_status(k, &part.dag);
                }
            },
        )
        .ok_or_else(too_many)?;
        let counted = compact(pstat.items.len(), |i| pstat.items[i] == 0);
        let n_parts = counted.len();
        let part_at = |j: usize| -> (usize, usize) {
            let i = counted[j] as usize;
            let k = pstat.offsets.partition_point(|&o| o as usize <= i) - 1;
            (k, i - pstat.offsets[k] as usize)
        };
        let part_dag = |j: usize| {
            let (k, p) = part_at(j);
            (k, &cell(k).parts.parts[p].dag)
        };
        let pbase = row_offsets(n_parts, |j| {
            u32::try_from(part_dag(j).1.ops.len()).unwrap_or(0)
        })
        .ok_or_else(too_many)?;
        let off_f = 2 + n_in;
        let off_p = off_f + fbase[fnets.len()] as usize;
        let total = off_p + pbase[n_parts] as usize;
        if total >= 1 << 30 {
            return Err(err(BuildError::TooManyNodes));
        }
        let lvl: Vec<AtomicU32> = map_range(total, |_| AtomicU32::new(0));

        // The level and the node of every function, the flop outputs first, then the waves.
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
                Var::State => state(k),
                Var::Tick(_) => 1,
            }
        };
        let do_net = |n: usize| {
            let (Some((k, d)), i) = (dag_of(n), fpos[n]) else {
                return;
            };
            let base = off_f + fbase[i as usize] as usize;
            let var = |v: Var| var_id(k, v);
            levels_of(d, base, &lvl, &var);
            net_id[n].store(node_id(d.outs[0], d, base, &var), Ordering::Relaxed);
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
        let _: Vec<()> = map_range(n_parts, |j| {
            let (k, d) = part_dag(j);
            levels_of(d, off_p + pbase[j] as usize, &lvl, &|v| var_id(k, v));
        });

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
        let mut by_slot: Vec<u32> = map_range(total, k32);
        sort_by_key(&mut by_slot, |&c| lv[c as usize]);
        let cuts: Vec<usize> = map_range(depth + 1, |l| {
            by_slot.partition_point(|&c| (lv[c as usize] as usize) < l)
        });
        let counts: Vec<u32> = (0..depth).map(|l| k32(cuts[l + 1] - cuts[l])).collect();
        drop(lv);
        let slot_of = scatter(total, NONE, total, |s| Some((by_slot[s], k32(s))));
        let node = |c: usize| -> Spec {
            let c = by_slot[c] as usize;
            if c == 0 {
                return Spec::Zero;
            }
            if c < off_f {
                return Spec::Input;
            }
            if c < off_p {
                let i = fbase[..fnets.len()].partition_point(|&b| b as usize <= c - off_f) - 1;
                let n = fnets[i] as usize;
                let Some((k, d)) = dag_of(n) else {
                    return Spec::Zero;
                };
                let base = off_f + fbase[i] as usize;
                let var = |v: Var| var_id(k, v);
                return spec_of(d.ops[c - base], &|r| node_id(r, d, base, &var), &slot_of);
            }
            let j = pbase[..n_parts].partition_point(|&b| b as usize <= c - off_p) - 1;
            let (k, d) = part_dag(j);
            let base = off_p + pbase[j] as usize;
            let var = |v: Var| var_id(k, v);
            spec_of(d.ops[c - base], &|r| node_id(r, d, base, &var), &slot_of)
        };
        let graph = Graph::placed(&counts, node).map_err(err)?;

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
        // The slots of the counts of the counted parts.
        let outs = csr_by_rows(
            n_parts,
            0u32,
            |j| u32::try_from(part_dag(j).1.outs.len()).unwrap_or(0),
            |j, row| {
                let (k, d) = part_dag(j);
                let base = off_p + pbase[j] as usize;
                let var = |v: Var| var_id(k, v);
                for (r, &o) in row.iter_mut().zip(&d.outs) {
                    *r = slot_of[node_id(o, d, base, &var) as usize];
                }
            },
        )
        .ok_or_else(too_many)?;
        let part_folds = fold_rows(n_inst, PartClass::ALL.len(), |k, emit| {
            for &st in pstat.row(k) {
                if st != 0 {
                    emit(usize::from(st) - 1, k32(k));
                }
            }
            for (_, s) in &cell(k).parts.skipped {
                emit(
                    match s {
                        Skip::TooLarge => 3,
                        Skip::Inout => 4,
                    },
                    k32(k),
                );
            }
        });
        let parts = PartPlan {
            inst: map_range(n_parts, |j| k32(part_at(j).0)),
            part: map_range(n_parts, |j| u16::try_from(part_at(j).1).unwrap_or(u16::MAX)),
            off: outs.offsets,
            slots: outs.items,
            folds: part_folds,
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
        let cells: Vec<CellParts> = cells.into_iter().map(|c| c.parts).collect();
        Ok(Plan {
            graph,
            slot,
            class,
            inputs,
            folds,
            flop_outputs,
            flop_clock_miss,
            parts,
            cells,
            tick: slot_of[1],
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
        for (c, f) in PartClass::ALL.iter().zip(&self.parts.folds) {
            if f.count == 0 {
                continue;
            }
            out.push((
                c.code().as_str().to_owned(),
                Diagnostic::new(
                    c.code(),
                    format!(
                        "{} parts of cells (the leakage states or the internal power of a pin) \
                         are not counted: each {} ({}); they take the probability model; the \
                         first instances: {}",
                        f.count,
                        match c {
                            PartClass::State | PartClass::Pin | PartClass::Clock =>
                                "reads what \
                                the replay does not know",
                            PartClass::TooLarge => "has a condition the counts do not read",
                            PartClass::Inout => "is on an inout pin",
                        },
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

    #[test]
    fn a_node_that_is_none_has_the_zero_slot_in_a_spec() {
        // A reference to a node with no slot is the zero row, never an index out of range.
        let e = spec_of(Op::And(Ref::FALSE, Ref::TRUE), &|_| NONE, &[7, 8]);
        assert!(matches!(e, Spec::And(..)));
    }
}
