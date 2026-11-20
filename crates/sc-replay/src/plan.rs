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
//! Work: the tables (drivers, readers, arcs) are built by rows in parallel, the clock sets are a
//! parallel search by frontier (`sc_kernel::reach`), the order is the levels of the arcs by
//! waves in parallel (`sc_kernel::levels`), the readiness of the nets of a level is decided in
//! parallel, and the classes are made and counted in parallel. What stays serial is the emission
//! of the nodes into the kernel's `Builder` (one pass over the simulated nets and the matched
//! flops, integer work per node): the one serial part that grows with the design, with its
//! measured share on the design page.
//!
//! Memory: about 100 bytes per net for the tables of the plan ([`NET_BYTES`]) and 80 bytes per
//! node for the graph and the counts ([`NODE_BYTES`]), besides the values of a block.

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::library::{Aig, FnVar, Function, PinDirection};
use sc_kernel::{
    GRAIN, Levels, compact, csr_by_rows, csr_from_pairs, levels, map_range, min_into, reach,
    sort_by_key,
};
use sc_sim::{BuildError, Builder, Edge, Graph, Id};

use crate::codes::{
    RPL0005, RPL0011, RPL0012, RPL0014, RPL0015, RPL0039, RPL0040, RPL0041, RPL0042, RPL0043,
    RPL0044, RPL0045, RPL0046, RPL0047, RPL0048, RPL0049,
};
use crate::mapping::FIRST;
use crate::netlist::{NONE, Netlist};

/// The bytes of the tables of the plan per net (an estimate, checked by the measure test).
pub const NET_BYTES: u64 = 100;

/// The bytes of the graph, the counts and the sources per node.
pub const NODE_BYTES: u64 = 80;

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

/// How an output pin is computed.
#[derive(Clone, Debug)]
pub(crate) enum Calc {
    /// A truth table over the variables, in order.
    Table(u64),
    /// An and-inverter graph over the variables.
    Aig(Aig),
}

/// One output pin of a cell: its function and the variables it reads.
#[derive(Clone, Debug)]
pub(crate) struct OutFn {
    pub pin: u16,
    pub vars: Vec<FnVar>,
    pub calc: Calc,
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

fn cell_fn(libs: &sc_db::LibSet, lc: LibCellId) -> CellFn {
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
        let (vars, calc) = match f {
            Function::TruthTable { vars, bits } => (vars.clone(), Calc::Table(*bits)),
            Function::Aig(a) => (a.vars.clone(), Calc::Aig(a.clone())),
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
        outs.push(OutFn {
            pin,
            vars,
            calc,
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
    CellFn {
        kind,
        outs,
        gate_clock,
        clk,
    }
}

/// The trace bits the replay takes its inputs from.
#[derive(Clone, Debug, Default)]
pub struct Matches {
    /// Matched flops: the position in [`Netlist::flops`] and the trace bit.
    pub flops: Vec<(u32, u32)>,
    /// Matched ports: the position in [`Netlist::ports`] and the trace bit.
    pub ports: Vec<(u32, u32)>,
}

/// The graph, and the class of every net.
pub struct Plan {
    /// The graph of the simulated nets.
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
}

pub(crate) struct Build {
    pub b: Builder,
    pub zero: Option<Id>,
}

fn err(e: BuildError) -> Diagnostic {
    Diagnostic::new(RPL0005, format!("the graph of the replay is refused: {e}"))
}

fn bad_function(what: &str) -> Diagnostic {
    Diagnostic::new(
        RPL0011,
        format!("a function of the library is an AIG whose {what}"),
    )
}

impl Build {
    /// The edge of a literal of an AIG whose nodes are `nodes`.
    fn lit(nodes: &[Edge], l: u32) -> Edge {
        let e = nodes[(l >> 1) as usize];
        Edge::new(e.id(), e.inv() != (l & 1 == 1))
    }

    fn zero(&mut self) -> Result<Id, Diagnostic> {
        if let Some(z) = self.zero {
            return Ok(z);
        }
        let z = self.b.zero().map_err(err)?;
        self.zero = Some(z);
        Ok(z)
    }

    /// The node that holds the value of `out` over the edges of its variables.
    pub(crate) fn emit(&mut self, calc: &Calc, edges: &[Edge]) -> Result<Id, Diagnostic> {
        match calc {
            Calc::Table(bits) => self.b.table(*bits, edges).map_err(err),
            Calc::Aig(a) => {
                let z = self.zero()?;
                let mut nodes: Vec<Edge> = Vec::with_capacity(1 + a.vars.len() + a.ands.len());
                nodes.push(Edge::new(z, false));
                nodes.extend_from_slice(edges);
                for &[x, y] in &a.ands {
                    if (x >> 1) as usize >= nodes.len() || (y >> 1) as usize >= nodes.len() {
                        return Err(bad_function(
                            "and-node reads a node that does not exist yet",
                        ));
                    }
                    let id = self
                        .b
                        .and(Self::lit(&nodes, x), Self::lit(&nodes, y))
                        .map_err(err)?;
                    nodes.push(Edge::new(id, false));
                }
                if (a.output >> 1) as usize >= nodes.len() {
                    return Err(bad_function("output names no node"));
                }
                let out = Self::lit(&nodes, a.output);
                // The net needs a row of its own: a copy or the complement of the edge.
                self.b
                    .table(
                        if out.inv() { 0b01 } else { 0b10 },
                        &[Edge::new(out.id(), false)],
                    )
                    .map_err(err)
            }
        }
    }
}

/// The input node of `net` for an emitted function, `RPL0012` when it has none.
fn node_of(node: &[Option<Id>], net: u32) -> Result<Id, Diagnostic> {
    node.get(net as usize).copied().flatten().ok_or_else(|| {
        Diagnostic::new(
            RPL0012,
            format!("an input of a ready cell (net {net}) has no node"),
        )
    })
}

/// Whether bit `i` of a bitset of words is set.
fn bit(words: &[u64], i: usize) -> bool {
    words[i / 64] >> (i % 64) & 1 == 1
}

/// The classes counted in parallel: chunks of [`GRAIN`] nets each count and keep their first
/// names, merged in chunk order (so the first names are the lowest positions).
fn fold(class: &[NetClass]) -> Vec<Fold> {
    let n = NetClass::ALL.len();
    let parts: Vec<Vec<Fold>> = map_range(class.len().div_ceil(GRAIN), |c| {
        let mut f = vec![Fold::default(); n];
        for (i, k) in class[c * GRAIN..((c + 1) * GRAIN).min(class.len())]
            .iter()
            .enumerate()
        {
            let e = &mut f[k.index()];
            e.count += 1;
            if e.first.len() < FIRST {
                e.first.push(u32::try_from(c * GRAIN + i).unwrap_or(NONE));
            }
        }
        f
    });
    let mut out = vec![Fold::default(); n];
    for p in parts {
        for (o, f) in out.iter_mut().zip(p) {
            o.count += f.count;
            let room = FIRST.saturating_sub(o.first.len());
            o.first.extend(f.first.into_iter().take(room));
        }
    }
    out
}

impl Plan {
    /// Builds the graph.
    ///
    /// # Errors
    /// `RPL0014` for a clock that is no input port of the top module, `RPL0005` for a function
    /// of the library that the kernel refuses, `RPL0011` for a function that is not well formed,
    /// `RPL0012` for a broken internal rule.
    #[allow(
        clippy::too_many_lines,
        reason = "the tables, the clock sets, the order and the classes of one graph, in order"
    )]
    pub fn new(nl: &Netlist<'_>, clock: &str, matches: &Matches) -> Result<Plan, Diagnostic> {
        let n_nets = nl.nets.len();
        let n_inst = nl.insts.len();
        let clock_nets = nl.clock_nets(clock)?;
        let cells: Vec<CellFn> = map_range(nl.libs.cell_count() as usize, |i| {
            cell_fn(nl.libs, LibCellId::new(u32::try_from(i).unwrap_or(0)))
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

        // The sources: input ports and matched flops (serial: the builder).
        let mut bd = Build {
            b: Builder::with_capacity(n_nets),
            zero: None,
        };
        let mut node: Vec<Option<Id>> = vec![None; n_nets];
        // The zero row first, then the inputs in the order of their trace bits, so that the rows
        // of the inputs are consecutive in that order (the parallel copy of a block).
        bd.zero()?;
        let mut inputs: Vec<(Id, u32)> = Vec::new();
        let mut order: Vec<(u32, u8, u32)> =
            Vec::with_capacity(matches.ports.len() + matches.flops.len());
        order.extend(
            matches
                .ports
                .iter()
                .enumerate()
                .map(|(i, &(_, bit))| (bit, 0, k32(i))),
        );
        order.extend(
            matches
                .flops
                .iter()
                .enumerate()
                .map(|(i, &(_, bit))| (bit, 1, k32(i))),
        );
        sort_by_key(&mut order, |&x| x);
        let mut flop_outputs = 0u64;
        for &(bit, kind, i) in &order {
            if kind == 0 {
                let p = &nl.ports[matches.ports[i as usize].0 as usize];
                if !p.input || p.net == NONE {
                    continue;
                }
                let n = p.net as usize;
                if blocked[n] || node[n].is_some() {
                    continue;
                }
                let id = bd.b.input().map_err(err)?;
                node[n] = Some(id);
                inputs.push((id, bit));
                continue;
            }
            let k = nl.flops[matches.flops[i as usize].0 as usize] as usize;
            let state = bd.b.input().map_err(err)?;
            inputs.push((state, bit));
            let pins = nl.pins(k);
            for o in &cell(k).outs {
                let n = pins[usize::from(o.pin)];
                if n == NONE || blocked[n as usize] || node[n as usize].is_some() || o.three_state {
                    continue;
                }
                // `IQN` is the complement of `IQ`; a cell whose `clear_preset_var` makes the two
                // equal while clear and preset are both active is replayed as the complement
                // (the page names the limit).
                let edges: Vec<Edge> = o
                    .vars
                    .iter()
                    .map(|v| Edge::new(state, matches!(v, FnVar::State(1))))
                    .collect();
                let id = bd.emit(&o.calc, &edges)?;
                node[n as usize] = Some(id);
                flop_outputs += 1;
            }
        }

        // The order: the levels of the arcs from an input net of a combinational output to the
        // net it drives.
        let comb_fn = |n: usize| -> Option<(u32, &OutFn)> {
            let (k, pin) = driver(n)?;
            if ndriv(n) != 1 || cell(k as usize).kind != Kind::Comb {
                return None;
            }
            cell(k as usize)
                .outs
                .iter()
                .find(|o| o.pin == pin)
                .map(|o| (k, o))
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
                    o.vars.iter().filter_map(move |v| match v {
                        FnVar::Pin(p) if pins[usize::from(*p)] != NONE => {
                            Some((pins[usize::from(*p)], out))
                        }
                        _ => None,
                    })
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
        for l in 0..waves.len() {
            let row = by_level.row(l);
            // Ready: not blocked, every input pin on a net that is simulated.
            let ready: Vec<bool> = map_range(row.len(), |i| {
                let m = row[i] as usize;
                if blocked[m] {
                    return false;
                }
                let Some((k, o)) = comb_fn(m) else {
                    return false;
                };
                let pins = nl.pins(k as usize);
                !o.three_state
                    && o.vars.iter().all(|v| match v {
                        FnVar::Pin(p) => {
                            let n = pins[usize::from(*p)];
                            n != NONE && node[n as usize].is_some()
                        }
                        FnVar::State(_) => false,
                    })
            });
            for (i, &m) in row.iter().enumerate() {
                if !ready[i] {
                    continue;
                }
                let Some((k, o)) = comb_fn(m as usize) else {
                    continue;
                };
                let pins = nl.pins(k as usize);
                let mut edges: Vec<Edge> = Vec::with_capacity(o.vars.len());
                for v in &o.vars {
                    if let FnVar::Pin(p) = v {
                        edges.push(Edge::new(node_of(&node, pins[usize::from(*p)])?, false));
                    }
                }
                node[m as usize] = Some(bd.emit(&o.calc, &edges)?);
            }
        }

        // The classes: the cause for a net that is not simulated.
        let class: Vec<NetClass> = map_range(n_nets, |n| {
            if node[n].is_some() {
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
                        let open = o.vars.iter().any(|v| match v {
                            FnVar::Pin(p) => pins[usize::from(*p)] == NONE,
                            FnVar::State(_) => false,
                        });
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

        let Build { b, .. } = bd;
        let graph = b.build();
        let slot: Vec<u32> = map_range(n_nets, |n| {
            node[n].map_or(NONE, |id| u32::try_from(graph.slot(id)).unwrap_or(NONE))
        });
        let inputs: Vec<(u32, u32)> = inputs
            .iter()
            .map(|&(id, bit)| (u32::try_from(graph.slot(id)).unwrap_or(NONE), bit))
            .collect();
        Ok(Plan {
            graph,
            slot,
            class,
            inputs,
            folds,
            flop_outputs,
            flop_clock_miss,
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
    fn an_input_with_no_node_is_the_error_of_a_broken_rule() {
        let e = node_of(&[None, None], 1).unwrap_err();
        assert_eq!(e.code().as_str(), "RPL0012");
        assert!(e.message.contains("net 1"), "{}", e.message);
        let e = node_of(&[], 5).unwrap_err();
        assert_eq!(e.code().as_str(), "RPL0012");
    }

    #[test]
    fn an_and_node_that_reads_a_missing_node_is_not_well_formed() {
        let mut bd = Build {
            b: Builder::new(),
            zero: None,
        };
        let a = bd.b.input().unwrap();
        let aig = |ands: Vec<[u32; 2]>, output: u32| {
            Calc::Aig(Aig {
                vars: vec![FnVar::Pin(0)],
                ands,
                output,
            })
        };
        let e = bd
            .emit(&aig(vec![[2, 8]], 4), &[Edge::new(a, false)])
            .unwrap_err();
        assert_eq!(e.code().as_str(), "RPL0011");
        assert!(e.message.contains("does not exist yet"), "{}", e.message);
        let e = bd
            .emit(&aig(vec![], 40), &[Edge::new(a, false)])
            .unwrap_err();
        assert_eq!(e.code().as_str(), "RPL0011");
        assert!(e.message.contains("output names no node"), "{}", e.message);
    }
}
