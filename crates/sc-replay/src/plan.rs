//! The graph of the replay: which nets are simulated, as which node, and why the others are not.
//!
//! A net is **simulated** when its value is known for every cycle of the trace: an input port
//! the trace holds, the output of a matched flop, the output of a combinational cell whose input
//! nets are all simulated, a constant. Every other net is in one class ([`NetClass`]) and is not
//! in the graph. The classes are counted with their first names in the report.
//!
//! The clock network (the nets that the clock port reaches through combinational cells and
//! clock gates; a flop, a latch or a macro ends it) is never simulated: the replay samples once
//! per cycle, which says nothing about a clock.
//!
//! Serial parts: the passes over the instances, the pins and the nets (one each, integers), the
//! ready queue of the dependency order, and `Builder::build` (one pass over the nodes). They run
//! once per replay, before any block, and cost integer work per node; the blocks run in parallel.

use std::collections::VecDeque;

use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::library::{Aig, FnVar, Function, PinDirection, SeqKind};
use sc_sim::{BuildError, Builder, Edge, Graph, Id};

use crate::codes::RPL0005;
use crate::mapping::FIRST;
use crate::netlist::{NONE, Netlist};

/// Why a net is or is not in the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NetClass {
    /// The value is known for every cycle: it is in the graph.
    Simulated,
    /// A net of the clock network.
    Clock,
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
    /// The output of a combinational cell in a loop of combinational cells.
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
    pub const ALL: [NetClass; 12] = [
        NetClass::Simulated,
        NetClass::Clock,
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

    /// The name in a report.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            NetClass::Simulated => "simulated",
            NetClass::Clock => "clock",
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
            NetClass::Clock => "net of the clock network",
            NetClass::UnmatchedPort => "input port with no bit of the trace of that name",
            NetClass::UnmatchedRegister => "output of a flop with no register of the trace",
            NetClass::OtherSequential => "output of a latch or a clock cell, not a clock net",
            NetClass::OpenInput => "output of a cell with an input pin on no net",
            NetClass::Propagated => "output of a cell that reads a net that is not simulated",
            NetClass::Loop => "output of a cell in a loop of combinational cells",
            NetClass::NoFunction => "output of a cell with no usable function on that pin",
            NetClass::ThreeState => "output of a three-state pin",
            NetClass::Undriven => "no driver and no input port",
            NetClass::MultiDriver => "more than one driver",
        }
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
}

fn cell_fn(libs: &sc_db::LibSet, lc: LibCellId) -> CellFn {
    let m = libs.master(lc);
    let kind = match m.seq.as_ref() {
        None => Kind::Comb,
        Some(s) if s.kind == SeqKind::Flop && s.clock_gate.is_none() && s.next_state.is_some() => {
            Kind::Flop
        }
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
    CellFn {
        kind,
        outs,
        gate_clock,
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
    /// The inputs: the slot and the trace bit, in slot order of creation.
    pub inputs: Vec<(u32, u32)>,
    /// The count and the first nets of each class, in [`NetClass::ALL`] order.
    pub folds: Vec<Fold>,
    /// The outputs of matched flops whose pin has a function over the state, and the others
    /// that stay out, as a count.
    pub flop_outputs: u64,
}

pub(crate) struct Build {
    pub cells: Vec<CellFn>,
    pub b: Builder,
    /// The node of each net by position.
    pub node: Vec<Option<Id>>,
    pub zero: Option<Id>,
}

fn err(e: BuildError) -> Diagnostic {
    Diagnostic::new(RPL0005, format!("the graph of the replay is refused: {e}"))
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
                        return Err(Diagnostic::new(
                            RPL0005,
                            "a function of the library is an AIG whose and-node reads a node \
                             that does not exist yet"
                                .to_owned(),
                        ));
                    }
                    let id = self
                        .b
                        .and(Self::lit(&nodes, x), Self::lit(&nodes, y))
                        .map_err(err)?;
                    nodes.push(Edge::new(id, false));
                }
                if (a.output >> 1) as usize >= nodes.len() {
                    return Err(Diagnostic::new(
                        RPL0005,
                        "a function of the library is an AIG whose output names no node".to_owned(),
                    ));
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

impl Plan {
    /// Builds the graph.
    ///
    /// # Errors
    /// `RPL0005` for a function of the library that the kernel refuses.
    #[allow(
        clippy::too_many_lines,
        reason = "the sources, the dependency order and the classes of one graph, in order"
    )]
    pub fn new(nl: &Netlist<'_>, clock: &str, matches: &Matches) -> Result<Plan, Diagnostic> {
        let n_nets = nl.nets.len();
        let cells: Vec<CellFn> = sc_kernel::map_range(nl.libs.cell_count() as usize, |i| {
            cell_fn(nl.libs, LibCellId::new(u32::try_from(i).unwrap_or(0)))
        });
        // Drivers: the output pins that have a function, and every output pin of a cell.
        let mut ndriv = vec![0u8; n_nets];
        let mut driver = vec![(NONE, 0u16); n_nets];
        for k in 0..nl.insts.len() {
            let pins = nl.pins(k);
            for o in nl.outputs(k) {
                let n = pins[o];
                if n == NONE {
                    continue;
                }
                let n = n as usize;
                ndriv[n] = ndriv[n].saturating_add(1);
                let pin = u16::try_from(o).unwrap_or(u16::MAX);
                driver[n] = (u32::try_from(k).unwrap_or(NONE), pin);
            }
        }
        let input_port: Vec<bool> = {
            let mut v = vec![false; n_nets];
            for p in &nl.ports {
                if p.input && p.net != NONE {
                    v[p.net as usize] = true;
                }
            }
            v
        };
        // The readers of each net: instance and pin, for the input pins.
        let mut off = vec![0u32; n_nets + 1];
        for k in 0..nl.insts.len() {
            let m = nl.master(k);
            for (i, &n) in nl.pins(k).iter().enumerate() {
                if n != NONE && m.pins[i].direction != PinDirection::Output {
                    off[n as usize + 1] += 1;
                }
            }
        }
        for i in 0..n_nets {
            off[i + 1] += off[i];
        }
        let mut fill = off.clone();
        let mut reads: Vec<(u32, u16)> = vec![(0, 0); off[n_nets] as usize];
        for k in 0..nl.insts.len() {
            let m = nl.master(k);
            for (i, &n) in nl.pins(k).iter().enumerate() {
                if n != NONE && m.pins[i].direction != PinDirection::Output {
                    reads[fill[n as usize] as usize] = (
                        u32::try_from(k).unwrap_or(NONE),
                        u16::try_from(i).unwrap_or(u16::MAX),
                    );
                    fill[n as usize] += 1;
                }
            }
        }
        drop(fill);
        let readers = |n: usize| &reads[off[n] as usize..off[n + 1] as usize];

        // The clock network.
        let mut is_clock = vec![false; n_nets];
        let mut queue: VecDeque<u32> = VecDeque::new();
        for p in &nl.ports {
            if p.input && p.net != NONE && p.name == clock && !is_clock[p.net as usize] {
                is_clock[p.net as usize] = true;
                queue.push_back(p.net);
            }
        }
        while let Some(n) = queue.pop_front() {
            for &(k, p) in readers(n as usize) {
                let c = &cells[nl.insts[k as usize].lc.index()];
                let through = match c.kind {
                    Kind::Comb => true,
                    Kind::OtherSeq => c.gate_clock == Some(p),
                    Kind::Flop => false,
                };
                if !through {
                    continue;
                }
                for o in nl.outputs(k as usize) {
                    let m = nl.pins(k as usize)[o];
                    if m != NONE && !is_clock[m as usize] {
                        is_clock[m as usize] = true;
                        queue.push_back(m);
                    }
                }
            }
        }

        let mut bd = Build {
            cells,
            b: Builder::with_capacity(n_nets),
            node: vec![None; n_nets],
            zero: None,
        };
        let mut inputs: Vec<(Id, u32)> = Vec::new();
        let mut blocked = vec![false; n_nets];
        for n in 0..n_nets {
            blocked[n] = is_clock[n] || ndriv[n] > 1 || (ndriv[n] == 1 && input_port[n]);
        }
        let mut sim_queue: VecDeque<u32> = VecDeque::new();
        // The input ports the trace holds.
        for &(pi, bit) in &matches.ports {
            let p = &nl.ports[pi as usize];
            if !p.input || p.net == NONE {
                continue;
            }
            let n = p.net as usize;
            if blocked[n] || bd.node[n].is_some() {
                continue;
            }
            let id = bd.b.input().map_err(err)?;
            bd.node[n] = Some(id);
            inputs.push((id, bit));
            sim_queue.push_back(p.net);
        }
        // The matched flops: a state input, and the outputs as functions of it.
        let mut flop_outputs = 0u64;
        for &(fi, bit) in &matches.flops {
            let k = nl.flops[fi as usize] as usize;
            let state = bd.b.input().map_err(err)?;
            inputs.push((state, bit));
            let pins = nl.pins(k);
            let outs = bd.cells[nl.insts[k].lc.index()].outs.clone();
            for o in &outs {
                let n = pins[usize::from(o.pin)];
                if n == NONE
                    || blocked[n as usize]
                    || bd.node[n as usize].is_some()
                    || o.three_state
                {
                    continue;
                }
                let edges: Vec<Edge> = o
                    .vars
                    .iter()
                    .map(|v| match v {
                        FnVar::State(1) => Edge::new(state, true),
                        _ => Edge::new(state, false),
                    })
                    .collect();
                let id = bd.emit(&o.calc, &edges)?;
                bd.node[n as usize] = Some(id);
                flop_outputs += 1;
                sim_queue.push_back(n);
            }
        }
        // Combinational outputs: the number of input pins not simulated yet; an output with a
        // pin on no net never becomes ready (`open`).
        let mut need = vec![0u32; n_nets];
        let mut open = vec![false; n_nets];
        let mut comb: Vec<bool> = vec![false; n_nets];
        for k in 0..nl.insts.len() {
            let c = &bd.cells[nl.insts[k].lc.index()];
            if c.kind != Kind::Comb {
                continue;
            }
            let pins = nl.pins(k);
            for o in &c.outs {
                let n = pins[usize::from(o.pin)];
                if n == NONE {
                    continue;
                }
                comb[n as usize] = true;
                for v in &o.vars {
                    if let FnVar::Pin(p) = v {
                        if pins[usize::from(*p)] == NONE {
                            open[n as usize] = true;
                        } else {
                            need[n as usize] += 1;
                        }
                    }
                }
            }
        }
        // Outputs with no inputs (tie cells) are ready at once.
        let ready: Vec<u32> = (0..n_nets)
            .filter(|&n| comb[n] && need[n] == 0 && !open[n] && !blocked[n])
            .map(|n| u32::try_from(n).unwrap_or(NONE))
            .collect();
        for n in ready {
            let (k, pin) = driver[n as usize];
            let k = k as usize;
            let c = &bd.cells[nl.insts[k].lc.index()];
            let Some(o) = c.outs.iter().find(|o| o.pin == pin).cloned() else {
                continue;
            };
            if o.three_state {
                continue;
            }
            let id = bd.emit(&o.calc, &[])?;
            bd.node[n as usize] = Some(id);
            sim_queue.push_back(n);
        }
        // The dependency order.
        while let Some(n) = sim_queue.pop_front() {
            for &(k, p) in readers(n as usize) {
                let k = k as usize;
                let lc = nl.insts[k].lc.index();
                if bd.cells[lc].kind != Kind::Comb {
                    continue;
                }
                let pins = nl.pins(k);
                let outs = bd.cells[lc].outs.clone();
                for o in &outs {
                    let m = pins[usize::from(o.pin)];
                    if m == NONE || !o.vars.contains(&FnVar::Pin(p)) {
                        continue;
                    }
                    let m = m as usize;
                    need[m] -= 1;
                    if need[m] == 0
                        && !open[m]
                        && !blocked[m]
                        && !o.three_state
                        && bd.node[m].is_none()
                    {
                        let mut edges: Vec<Edge> = Vec::with_capacity(o.vars.len());
                        for v in &o.vars {
                            let FnVar::Pin(q) = v else { continue };
                            let id = bd.node[pins[usize::from(*q)] as usize].ok_or_else(|| {
                                Diagnostic::new(
                                    RPL0005,
                                    "an input of a ready cell has no node".to_owned(),
                                )
                            })?;
                            edges.push(Edge::new(id, false));
                        }
                        let id = bd.emit(&o.calc, &edges)?;
                        bd.node[m] = Some(id);
                        sim_queue.push_back(u32::try_from(m).unwrap_or(NONE));
                    }
                }
            }
        }

        // The classes of the nets that are not simulated. A net not simulated taints the
        // combinational outputs that read it.
        let mut class = vec![NetClass::Simulated; n_nets];
        let mut tainted = vec![false; n_nets];
        let mut tq: VecDeque<u32> = VecDeque::new();
        for n in 0..n_nets {
            if bd.node[n].is_some() {
                continue;
            }
            let c = if is_clock[n] {
                Some(NetClass::Clock)
            } else if ndriv[n] > 1 || (ndriv[n] == 1 && input_port[n]) {
                Some(NetClass::MultiDriver)
            } else if input_port[n] && ndriv[n] == 0 {
                Some(NetClass::UnmatchedPort)
            } else if ndriv[n] == 0 {
                Some(NetClass::Undriven)
            } else {
                let (k, pin) = driver[n];
                let cf = &bd.cells[nl.insts[k as usize].lc.index()];
                match cf.kind {
                    Kind::Comb => {
                        let o = cf.outs.iter().find(|o| o.pin == pin);
                        match o {
                            Some(o) if o.three_state => Some(NetClass::ThreeState),
                            Some(_) if open[n] => Some(NetClass::OpenInput),
                            Some(_) => None,
                            None => Some(NetClass::NoFunction),
                        }
                    }
                    Kind::Flop => {
                        if cf.outs.iter().any(|o| o.pin == pin) {
                            Some(NetClass::UnmatchedRegister)
                        } else {
                            Some(NetClass::NoFunction)
                        }
                    }
                    Kind::OtherSeq => Some(NetClass::OtherSequential),
                }
            };
            if let Some(c) = c {
                class[n] = c;
                tainted[n] = true;
                tq.push_back(u32::try_from(n).unwrap_or(NONE));
            }
        }
        while let Some(n) = tq.pop_front() {
            for &(k, _) in readers(n as usize) {
                let k = k as usize;
                if bd.cells[nl.insts[k].lc.index()].kind != Kind::Comb {
                    continue;
                }
                let pins = nl.pins(k);
                for o in &bd.cells[nl.insts[k].lc.index()].outs {
                    let m = pins[usize::from(o.pin)];
                    if m != NONE && !tainted[m as usize] && bd.node[m as usize].is_none() {
                        tainted[m as usize] = true;
                        class[m as usize] = NetClass::Propagated;
                        tq.push_back(m);
                    }
                }
            }
        }
        // What is left: outputs that read nothing tainted and are not ready, so they sit in a
        // loop of combinational cells.
        for n in 0..n_nets {
            if bd.node[n].is_none() && !tainted[n] {
                class[n] = NetClass::Loop;
            }
        }

        let Build { b, node, .. } = bd;
        let graph = b.build();
        let slot: Vec<u32> = node
            .iter()
            .map(|id| id.map_or(NONE, |id| u32::try_from(graph.slot(id)).unwrap_or(NONE)))
            .collect();
        let mut inputs: Vec<(u32, u32)> = inputs
            .iter()
            .map(|&(id, bit)| (u32::try_from(graph.slot(id)).unwrap_or(NONE), bit))
            .collect();
        inputs.sort_by_key(|&(_, bit)| bit);
        let mut folds = vec![Fold::default(); NetClass::ALL.len()];
        for (n, c) in class.iter().enumerate() {
            let f = &mut folds[NetClass::ALL.iter().position(|x| x == c).unwrap_or(0)];
            f.count += 1;
            if f.first.len() < FIRST {
                f.first.push(u32::try_from(n).unwrap_or(NONE));
            }
        }
        Ok(Plan {
            graph,
            slot,
            class,
            inputs,
            folds,
            flop_outputs,
        })
    }
}
