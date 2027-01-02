//! Registers, resets and clocks: the one-clock encoding.
//!
//! [`clock_nets`] flattens the hierarchy and traces the clock of the run through identity
//! copies and recognised clock gates (see [`crate::clock_gate`]); [`one_clock`] encodes the
//! flattened design into an AIG, one step per clock cycle.
//!
//! # Semantics
//!
//! A step is one clock cycle: the values of a step are the values just before the active edge,
//! and a register takes its next value at the edge. The stored value of a register is `S`; the
//! value its output shows in a step is `q`. The controls of a register act in this order,
//! highest priority first (IEEE 1800-2023 9.4.2 for the edge, 9.2.2.4 for the flip-flop
//! process):
//!
//! 1. the asynchronous reset, active in this step: `q` is the reset value at once and the
//!    stored value is the reset value; an x on the reset merges the reset value with the next
//!    value, the value after data, enable, synchronous reset and gate (a bit is defined only
//!    where both agree); the visible output is a conditional on the reset;
//! 2. the clock enable of a recognised clock gate: without an edge the register holds;
//! 3. the synchronous reset, which takes effect at the next step whether or not `en` is
//!    active;
//! 4. the enable `en`, which holds the register while 0.
//!
//! An x on any of these controls merges the two values it chooses between. A register without
//! `init` starts at a free value in both encodings (rule "free start" of the semantics page): its
//! value latches are uninitialised AIGER latches, and in the dual encoding its x latches start at
//! 0. The two sides of a miter have their own latches, so their starts are independent. With
//! `init` it starts at that value, and an x bit of it is x (dual) or free (two-valued).
//!
//! # Clocks and gates
//!
//! The clock of the run is one top input port and one edge, or a list of ports with their edges. A clock is
//! followed bit by bit through instance ports, wiring and inverters. A register on the inverse of a clock
//! net (`not clk`, as the Word IR writes a falling edge) is the register on the other edge of
//! that net, and the latch of a clock gate on `not clk` with a high enable is the latch with a
//! low enable on `clk`. A [`crate::ir::ClockGate`] node, whose gated clock is enabled by `en | te`, is
//! accepted for either edge: the enable decides whether the edge of the run happens. The latch form is
//! recognised when its clock rises at an edge of the run.
//!
//! A clock net clocks a register, enters a gate, passes an instance port, wiring or an inverter, and
//! drives a clock pin of a cell that is not modelled (`CellTarget::clock_pins`, a memory view) or an output
//! port. Anything else reads it as data, a data input of a library cell among them: its value is made from the level of
//! the clock port, a free value in each step. A clock pin on any other net is `EQV0344`. At a pin and at a port both sides have to have the same wave: the same clock
//! (`Wave`, compared by `crate::miter`) and equal enables, which are a compared bit.
//!
//! # Latches
//!
//! A latch has no per-step encoding of its own. The only latch that one-clock mode accepts is
//! the latch of a standard clock gate (transparent while its clock is low, read only by the
//! `and` that forms the gated clock). It holds no state across steps: at the edge of a step it
//! holds the enable of that step, so the gate enable is that signal. Every other latch is
//! refused (`EQV0314`), so a loop through a transparent latch never reaches the encoder.
//! What is on the closing edge of a gated clock reads the enable that the latch holds: that is a register of the flat
//! design, made by `crate::clock_gate::levels`.
//!
//! # Cost
//!
//! Flattening, tracing and encoding are linear in the size of the flattened design (plus a
//! logarithmic factor for the maps and one sort of the read table). The output of a register
//! with an asynchronous reset is one merge node per register, so the nodes go through the
//! blaster in one topological pass. Flattening joins instance ports, so a cell that reads one
//! bit of a bus and drives another bit of it is a cycle of words but not of bits (the verifier
//! checks such cycles at bit level); before the blaster, the slices that a word-level pass cannot
//! order read the source bits of their range directly, which leaves the bits unchanged. Besides
//! the cost of the blasters, the other work is that pass, the bits it follows (each once) and
//! the diagnosis of a loop through an asynchronous reset, which runs only when that loop is found.
//! All are linear. No step is quadratic.

#![allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "bits a, b, d, e, g, s are the names of the rules; Rules is passed by reference like in the blasters"
)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;

use craft_core::hier_name::{Form, HierPath};

use crate::aig::{AigBuilder, Init, LatchId, Lit};
use crate::blast::fill::Fills;
use crate::blast::logic::{self, G, Hook, mutated};
use crate::blast::{self, Blasted, Encoding, Refusal, XLit};
use crate::clock_gate::{self, Gates, NetSrc, Root};
use crate::codes::{
    EQV0308, EQV0311, EQV0315, EQV0319, EQV0320, EQV0322, EQV0340, EQV0345, EQV0346,
};
use crate::ir::{
    Bit4, Bits4, Dir, Edge, InstTarget, Level, Model, Module, ModuleId, Node, Op, SelectForm, SigId,
};
use crate::left_out::LeftOut;
use crate::rules::Rules;
use crate::verify::verify_under;
use craft_model_aig::Side;

/// The clock of a run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ClockSpec {
    /// No clock: the design is purely combinational.
    None,
    /// One clock port of the top module and its active edge.
    One {
        /// The text of the clock port name.
        port: String,
        /// The active edge.
        edge: Edge,
    },
    /// The clock ports of the top module, each with the edges that a register may use. The run has
    /// the events that the two designs use of them ([`ClockEvent`]).
    Several(Vec<ClockPort>),
}

/// A clock port of the top module and the edges that a register may use.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClockPort {
    /// The text of the port name.
    pub port: String,
    /// Whether a register may be on the rising edge.
    pub pos: bool,
    /// Whether a register may be on the falling edge.
    pub neg: bool,
}

/// An edge of a clock port that clocks something.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClockEvent {
    /// The text of the port name.
    pub port: String,
    /// The edge.
    pub edge: Edge,
}

impl std::fmt::Display for ClockEvent {
    /// `posedge <port>` or `negedge <port>`: the name of the input that says whether it happens.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let edge = match self.edge {
            Edge::Pos => "posedge",
            Edge::Neg => "negedge",
        };
        write!(f, "{edge} {}", self.port)
    }
}

impl ClockSpec {
    /// The clock ports with their edges; none without a clock.
    #[must_use]
    pub fn ports(&self) -> Vec<ClockPort> {
        match self {
            ClockSpec::None => Vec::new(),
            ClockSpec::One { port, edge } => vec![ClockPort {
                port: port.clone(),
                pos: *edge == Edge::Pos,
                neg: *edge == Edge::Neg,
            }],
            ClockSpec::Several(ports) => ports.clone(),
        }
    }
}

/// Where an item of the flattened design came from: the instance path and the position in its
/// module.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Origin {
    pub path: u32,
    pub index: u32,
}

/// What a node of the flattened design stands for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NodeKind {
    /// A node of a module of the model.
    Plain,
    /// A node that `lower_async` added for the asynchronous reset of this register.
    AsyncReset(usize),
}

/// The design with all instances of modules inlined. Signals joined by an instance port are one
/// signal; the representative is the signal with the lowest number, so the signals of the top
/// module keep their numbers where they are the representative.
#[derive(Debug)]
pub(crate) struct Flat {
    pub module: crate::ir::Module,
    /// The flat signal of each signal of the top module.
    pub top_map: Vec<SigId>,
    pub inputs: Vec<(String, SigId)>,
    pub outputs: Vec<(String, SigId)>,
    /// The instance paths, each ending in `/`; the top module is the empty path.
    pub paths: Vec<String>,
    /// The instance path of each entry of `paths`, parallel to it; the key of the pairing.
    pub path_keys: Vec<HierPath>,
    /// The ordinal of the instance of each entry of `cell_in`.
    pub cell_in_ord: Vec<u32>,
    /// The ordinal of the instance of each entry of `cell_out`.
    pub cell_out_ord: Vec<u32>,
    /// The library cell instances, by ordinal: path, instance and library cell name.
    pub cells: Vec<(u32, HierPath, Arc<str>)>,
    pub node_org: Vec<Origin>,
    /// What each node stands for.
    pub node_kind: Vec<NodeKind>,
    pub reg_org: Vec<Origin>,
    pub latch_org: Vec<Origin>,
    pub gate_org: Vec<Origin>,
    /// The signals bound to inputs of library cell instances: path, instance, port, signal.
    pub cell_in: Vec<(u32, HierPath, String, SigId)>,
    /// The signals driven by outputs of library cell instances: path, instance, port, signal.
    pub cell_out: Vec<(u32, HierPath, String, SigId)>,
    /// The signals bound to the clock pins of library cell instances (`CellTarget::clock_pins`):
    /// path, instance, port, signal. They are not in `cell_in`.
    pub cell_clock: Vec<(u32, HierPath, String, SigId)>,
    /// The ordinal of the instance of each entry of `cell_clock`.
    pub cell_clock_ord: Vec<u32>,
    /// The library cell name of each entry of `cell_clock`.
    pub cell_clock_kind: Vec<Arc<str>>,
    /// The library cell name of each entry of `cell_in`.
    pub cell_in_kind: Vec<Arc<str>>,
    /// The library cell name of each entry of `cell_out`.
    pub cell_out_kind: Vec<Arc<str>>,
    /// For a register with an asynchronous reset: the node that merges the reset value with the
    /// stored value into the output of the register, and the signal of the reset value.
    pub reg_mux: Vec<Option<(usize, SigId)>>,
    /// The module of each path, parallel to `paths`.
    pub path_mod: Vec<ModuleId>,
    /// The number of the first signal of each path before the signals joined by instance ports
    /// are merged, parallel to `paths`.
    pub path_base: Vec<u32>,
    /// The named net bits that a one-bit signal drives, see [`NameSrc`].
    pub net_bits: Vec<(SigId, u32, NameSrc)>,
    /// The signal of each port of the modules below the top, in the order of the paths.
    pub port_sigs: Vec<SigId>,
}

impl Flat {
    /// The ports of the modules below the top with their signals: the path of the instance and the key of
    /// the port ([`crate::name::DeclName::key`]).
    fn inner_ports(&self, m: &Model) -> Vec<(String, SigId)> {
        let mut names = Vec::with_capacity(self.port_sigs.len());
        for (path, module) in self.paths.iter().zip(&self.path_mod).skip(1) {
            let ports = &m.modules[module.index()].ports;
            names.extend(ports.iter().map(|q| format!("{path}{}", q.name.key())));
        }
        names
            .into_iter()
            .zip(self.port_sigs.iter().copied())
            .collect()
    }
}

/// Where the declared name of a net bit sits in the module of a path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NameSrc {
    /// The one-bit signal of that number is named.
    Sig(u32),
    /// The operand `arg` of the concatenation node of that number drives a named signal.
    Concat { node: u32, arg: u32 },
}

impl Flat {
    /// The path of the instance `path`, then `inst`: the key of a cell instance.
    pub(crate) fn inst_key(&self, path: u32, inst: &HierPath) -> HierPath {
        self.path_keys[path as usize].concat(inst)
    }

    /// The path `path` for a label: its names joined with `.`, and a `.` after it (empty for
    /// the top module).
    pub(crate) fn dotted(&self, path: u32) -> String {
        let k = &self.path_keys[path as usize];
        if k.is_root() {
            String::new()
        } else {
            format!("{}.", k.display())
        }
    }

    /// `the top module` or `instance <path>`.
    pub(crate) fn place(&self, o: Origin) -> String {
        let p = &self.paths[o.path as usize];
        if p.is_empty() {
            "the top module".to_owned()
        } else {
            format!(
                "instance `{}`",
                craft_core::hier_name::join(
                    craft_core::hier_name::split(p).filter(|s| !s.is_empty())
                )
            )
        }
    }

    pub(crate) fn reg_label(&self, i: usize) -> String {
        let o = self.reg_org[i];
        let r = &self.module.regs[i];
        if r.name.0.is_empty() {
            format!("register {} in {}", o.index, self.place(o))
        } else {
            format!("register `{}` in {}", r.name, self.place(o))
        }
    }

    pub(crate) fn latch_label(&self, i: usize) -> String {
        let o = self.latch_org[i];
        let l = &self.module.latches[i];
        if l.name.0.is_empty() {
            format!("latch {} in {}", o.index, self.place(o))
        } else {
            format!("latch `{}` in {}", l.name, self.place(o))
        }
    }

    pub(crate) fn gate_label(&self, i: usize) -> String {
        let o = self.gate_org[i];
        format!("clock gate {} in {}", o.index, self.place(o))
    }

    pub(crate) fn node_label(&self, i: usize) -> String {
        match self.node_kind[i] {
            NodeKind::AsyncReset(r) => {
                return format!("the asynchronous reset of {}", self.reg_label(r));
            }
            NodeKind::Plain => {}
        }
        let o = self.node_org[i];
        let op = format!("{:?}", self.module.nodes[i].op);
        let op = op
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default();
        format!("node {} ({op}) in {}", o.index, self.place(o))
    }

    pub(crate) fn width(&self, s: SigId) -> u32 {
        self.module.sigs[s.index()].width
    }
}

struct Flattener<'m> {
    m: &'m Model,
    /// The side of `m` and the library cells that the check leaves out.
    side: Side,
    left: &'m LeftOut,
    parent: Vec<u32>,
    widths: Vec<u32>,
    flat: Flat,
    ports: Vec<Option<BTreeMap<String, SigId>>>,
}

impl Flattener<'_> {
    fn find(&mut self, mut x: u32) -> u32 {
        while self.parent[x as usize] != x {
            let p = self.parent[x as usize];
            self.parent[x as usize] = self.parent[p as usize];
            x = self.parent[x as usize];
        }
        x
    }

    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            let (lo, hi) = (a.min(b), a.max(b));
            self.parent[hi as usize] = lo;
        }
    }

    fn alloc(&mut self, mid: ModuleId) -> u32 {
        let base = u32::try_from(self.widths.len()).unwrap_or(u32::MAX);
        let module = &self.m.modules[mid.index()];
        for (k, s) in module.sigs.iter().enumerate() {
            self.widths.push(s.width);
            self.parent
                .push(base + u32::try_from(k).unwrap_or(u32::MAX));
        }
        base
    }

    fn port_sig(&mut self, mid: ModuleId, port: &str) -> Option<SigId> {
        let m = self.m;
        self.ports[mid.index()]
            .get_or_insert_with(|| {
                m.modules[mid.index()]
                    .ports
                    .iter()
                    .map(|p| (p.name.to_string(), p.sig))
                    .collect()
            })
            .get(port)
            .copied()
    }

    /// Records the one-bit signals that carry a declared net name in module `module`: a named
    /// one-bit signal, and an operand of a concatenation that drives a named signal. The ports
    /// of a module other than the top are left out: the name of the port of a library cell is
    /// not the name of a net.
    fn net_bits_of(&mut self, module: &crate::ir::Module, path: u32, base: u32) {
        let skip: HashSet<u32> = if path == 0 {
            HashSet::new()
        } else {
            module.ports.iter().map(|p| p.sig.0).collect()
        };
        let width = |s: SigId| module.sigs[s.index()].width;
        for (i, sg) in module.sigs.iter().enumerate() {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            if sg.width == 1 && sg.name.is_some() && !skip.contains(&i) {
                self.flat
                    .net_bits
                    .push((SigId(i + base), path, NameSrc::Sig(i)));
            }
        }
        for (k, n) in module.nodes.iter().enumerate() {
            if n.op != Op::Concat
                || skip.contains(&n.out.0)
                || module.sigs[n.out.index()].name.is_none()
            {
                continue;
            }
            for (j, a) in n.args.iter().enumerate() {
                if width(*a) == 1 {
                    self.flat.net_bits.push((
                        SigId(a.0 + base),
                        path,
                        NameSrc::Concat {
                            node: u32::try_from(k).unwrap_or(u32::MAX),
                            arg: u32::try_from(j).unwrap_or(u32::MAX),
                        },
                    ));
                }
            }
        }
    }

    fn expand(&mut self, mid: ModuleId, base: u32, path: u32) -> Result<(), Vec<Diagnostic>> {
        let m = self.m;
        let module = &m.modules[mid.index()];
        let sh = |s: SigId| SigId(s.0 + base);
        let org = |k: usize| Origin {
            path,
            index: u32::try_from(k).unwrap_or(u32::MAX),
        };
        self.net_bits_of(module, path, base);
        for (k, n) in module.nodes.iter().enumerate() {
            let mut n = n.clone();
            map_node(&mut n, &sh);
            self.flat.module.nodes.push(n);
            self.flat.node_org.push(org(k));
            self.flat.node_kind.push(NodeKind::Plain);
        }
        for (k, r) in module.regs.iter().enumerate() {
            let mut r = r.clone();
            map_reg(&mut r, &sh);
            self.flat.module.regs.push(r);
            self.flat.reg_org.push(org(k));
        }
        for (k, l) in module.latches.iter().enumerate() {
            let mut l = l.clone();
            l.en = sh(l.en);
            l.d = sh(l.d);
            l.q = sh(l.q);
            self.flat.module.latches.push(l);
            self.flat.latch_org.push(org(k));
        }
        for (k, g) in module.clock_gates.iter().enumerate() {
            let mut g = g.clone();
            map_gate(&mut g, &sh);
            self.flat.module.clock_gates.push(g);
            self.flat.gate_org.push(org(k));
        }
        let prefix = self.flat.paths[path as usize].clone();
        for inst in &module.insts {
            match &inst.target {
                InstTarget::Module(c) => {
                    let cbase = self.alloc(*c);
                    let cpath = u32::try_from(self.flat.paths.len()).unwrap_or(u32::MAX);
                    self.flat.paths.push(craft_core::hier_name::scope_prefix(
                        &prefix,
                        inst.name.as_flat(),
                    ));
                    let key = self.flat.path_keys[path as usize].concat(&inst.name);
                    self.flat.path_keys.push(key);
                    self.flat.path_mod.push(*c);
                    self.flat.path_base.push(cbase);
                    self.expand(*c, cbase, cpath)?;
                    for conn in &inst.conns {
                        let Some(ps) = self.port_sig(*c, &conn.port) else {
                            return Err(vec![Diagnostic::new(
                                EQV0308,
                                format!(
                                    "instance `{prefix}{}` binds port `{}`, which module `{}` \
                                     does not have",
                                    inst.name.as_flat(),
                                    conn.port,
                                    m.modules[c.index()].name
                                ),
                            )]);
                        };
                        self.union(cbase + ps.0, base + conn.sig.0);
                    }
                }
                InstTarget::Cell(kind) => {
                    let above = &self.flat.path_keys[path as usize];
                    if self.left.has(self.side, above, inst) {
                        continue;
                    }
                    let ordinal = u32::try_from(self.flat.cells.len()).unwrap_or(u32::MAX);
                    let cell = (path, inst.name.clone(), kind.name.clone());
                    self.flat.cells.push(cell);
                    // A clock pin is no property; an open one would let the cell see no edge.
                    if let Some(pin) = kind
                        .clock_pins
                        .iter()
                        .find(|p| !inst.conns.iter().any(|c| c.port == **p))
                    {
                        return Err(vec![Diagnostic::new(
                            EQV0345,
                            format!(
                                "the clock pin `{pin}` of library cell instance `{prefix}{}` is not bound",
                                inst.name.as_flat()
                            ),
                        )]);
                    }
                    for conn in &inst.conns {
                        match conn.dir {
                            Dir::Out => {
                                self.flat.cell_out_ord.push(ordinal);
                                self.flat.cell_out_kind.push(kind.name.clone());
                                self.flat.cell_out.push((
                                    path,
                                    inst.name.clone(),
                                    conn.port.clone(),
                                    sh(conn.sig),
                                ));
                            }
                            Dir::In if kind.clock_pins.contains(&conn.port) => {
                                self.flat.cell_clock_ord.push(ordinal);
                                self.flat.cell_clock_kind.push(kind.name.clone());
                                self.flat.cell_clock.push((
                                    path,
                                    inst.name.clone(),
                                    conn.port.clone(),
                                    sh(conn.sig),
                                ));
                            }
                            Dir::In => {
                                self.flat.cell_in_ord.push(ordinal);
                                self.flat.cell_in_kind.push(kind.name.clone());
                                self.flat.cell_in.push((
                                    path,
                                    inst.name.clone(),
                                    conn.port.clone(),
                                    sh(conn.sig),
                                ));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn map_node(n: &mut Node, f: &impl Fn(SigId) -> SigId) {
    n.out = f(n.out);
    for a in &mut n.args {
        *a = f(*a);
    }
    if let Op::Tristate { en, d } = &mut n.op {
        *en = f(*en);
        *d = f(*d);
    }
}

fn map_reg(r: &mut crate::ir::Reg, f: &impl Fn(SigId) -> SigId) {
    r.clk = f(r.clk);
    r.d = f(r.d);
    r.q = f(r.q);
    r.en = r.en.map(f);
    if let Some((s, _)) = &mut r.sync_rst {
        *s = f(*s);
    }
    if let Some((s, _, v)) = &mut r.async_rst {
        *s = f(*s);
        *v = f(*v);
    }
}

fn map_gate(g: &mut crate::ir::ClockGate, f: &impl Fn(SigId) -> SigId) {
    g.clk = f(g.clk);
    g.en = f(g.en);
    g.te = f(g.te);
    g.gclk = f(g.gclk);
}

/// Inlines every instance of a module. An instance of a library cell becomes free values on its
/// outputs; its inputs are only recorded. An instance in `left` leaves nothing.
fn flatten(m: &Model, side: Side, left: &LeftOut) -> Result<Flat, Vec<Diagnostic>> {
    let mut fl = Flattener {
        m,
        side,
        left,
        parent: Vec::new(),
        widths: Vec::new(),
        flat: Flat {
            module: crate::ir::Module {
                name: "flat".to_owned(),
                ports: Vec::new(),
                sigs: Vec::new(),
                nodes: Vec::new(),
                regs: Vec::new(),
                latches: Vec::new(),
                clock_gates: Vec::new(),
                insts: Vec::new(),
            },
            top_map: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            paths: vec![String::new()],
            path_keys: vec![HierPath::root()],
            cells: Vec::new(),
            cell_in_ord: Vec::new(),
            cell_out_ord: Vec::new(),
            node_org: Vec::new(),
            node_kind: Vec::new(),
            reg_org: Vec::new(),
            latch_org: Vec::new(),
            gate_org: Vec::new(),
            cell_in: Vec::new(),
            cell_out: Vec::new(),
            cell_clock: Vec::new(),
            cell_clock_ord: Vec::new(),
            cell_clock_kind: Vec::new(),
            cell_in_kind: Vec::new(),
            cell_out_kind: Vec::new(),
            reg_mux: Vec::new(),
            path_mod: vec![m.top],
            path_base: vec![0],
            net_bits: Vec::new(),
            port_sigs: Vec::new(),
        },
        ports: vec![None; m.modules.len()],
    };
    let base = fl.alloc(m.top);
    fl.expand(m.top, base, 0)?;
    let total = fl.widths.len();
    let rep: Vec<u32> = (0..total)
        .map(|i| fl.find(u32::try_from(i).unwrap_or(u32::MAX)))
        .collect();
    let f = |s: SigId| SigId(rep[s.index()]);
    let widths = std::mem::take(&mut fl.widths);
    let mut flat = fl.flat;
    flat.module.sigs = widths
        .iter()
        .map(|w| crate::ir::Sig {
            width: *w,
            name: None,
        })
        .collect();
    for n in &mut flat.module.nodes {
        map_node(n, &f);
    }
    for r in &mut flat.module.regs {
        map_reg(r, &f);
    }
    for l in &mut flat.module.latches {
        l.en = f(l.en);
        l.d = f(l.d);
        l.q = f(l.q);
    }
    for g in &mut flat.module.clock_gates {
        map_gate(g, &f);
    }
    for c in flat
        .cell_in
        .iter_mut()
        .chain(flat.cell_out.iter_mut())
        .chain(flat.cell_clock.iter_mut())
    {
        c.3 = f(c.3);
    }
    for b in &mut flat.net_bits {
        b.0 = f(b.0);
    }
    for (module, base) in flat.path_mod.iter().zip(&flat.path_base).skip(1) {
        let ports = &m.modules[module.index()].ports;
        let sigs = ports.iter().map(|q| f(SigId(q.sig.0 + base)));
        flat.port_sigs.extend(sigs);
    }
    let top = &m.modules[m.top.index()];
    flat.top_map = (0..top.sigs.len()).map(|i| SigId(rep[i])).collect();
    for p in &top.ports {
        let entry = (p.name.key(), f(p.sig));
        match p.dir {
            Dir::In => flat.inputs.push(entry),
            Dir::Out => flat.outputs.push(entry),
        }
    }
    lower_async(&mut flat);
    Ok(flat)
}

/// Gives every register with an asynchronous reset a merge node: the output `q` of the register
/// becomes `rst_active ? reset_value : stored` (a conditional, so an x reset merges, IEEE
/// 1800-2023 11.4.11 Table 11-20) and the register's own `q` becomes the stored value. The
/// nodes that read the output then sit in the one topological pass of the combinational
/// blaster, with its z and x-label analysis.
fn lower_async(flat: &mut Flat) {
    flat.reg_mux = vec![None; flat.module.regs.len()];
    for i in 0..flat.module.regs.len() {
        let Some((rst, level, value)) = flat.module.regs[i].async_rst else {
            continue;
        };
        let q = flat.module.regs[i].q;
        let w = flat.width(q);
        let org = Origin {
            path: flat.reg_org[i].path,
            index: 0,
        };
        let sig = |flat: &mut Flat, width: u32| {
            flat.module.sigs.push(crate::ir::Sig { width, name: None });
            SigId(u32::try_from(flat.module.sigs.len() - 1).unwrap_or(u32::MAX))
        };
        let stored = sig(flat, w);
        // `value` is already a signal, driven by whatever `Reg::async_rst` records (a constant
        // for a single control, a small combinational mux of the two controls and the cell's
        // Liberty attributes for a library flip-flop with both `clear` and `preset`): no node
        // is built for it here, unlike `sel` and `mux` below.
        let rv = value;
        let node = |flat: &mut Flat, op: Op, args: Vec<SigId>, out: SigId| {
            flat.module.nodes.push(Node { op, args, out });
            flat.node_org.push(org);
            flat.node_kind.push(NodeKind::AsyncReset(i));
            flat.module.nodes.len() - 1
        };
        let sel = match level {
            Level::High => rst,
            Level::Low => {
                let n = sig(flat, 1);
                node(flat, Op::Not, vec![rst], n);
                n
            }
        };
        let mux = node(
            flat,
            Op::Mux {
                form: SelectForm::Cond,
            },
            vec![sel, rv, stored],
            q,
        );
        flat.module.regs[i].q = stored;
        flat.reg_mux[i] = Some((mux, rv));
    }
}

/// The traced clock nets of a design, ready for [`one_clock`].
#[derive(Debug)]
pub struct ClockNets {
    spec: ClockSpec,
    pub(crate) flat: Flat,
    roots: Vec<SigId>,
    gates: Option<Gates>,
    /// The events that the registers wait for. Empty for a run with one: then each step has it.
    /// `None` until the events of both designs are known ([`ClockNets::settle`]).
    events: Option<Vec<ClockEvent>>,
    /// The clock pins of cells that are behind a clock gate in one of the two designs. The enable of such a
    /// pin is compared like an input pin of the cell.
    gated_pins: BTreeSet<(HierPath, String)>,
    /// The clocks that the design makes. Their roots come after those of the clocks of the run.
    pub(crate) made: Vec<MadeRoot>,
}

/// A clock that logic, a register or a cell of the design makes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct MadeRoot {
    /// The names of its net: of the register that is the clock, of ports and of nets.
    pub names: Vec<String>,
    /// The clock ports whose level its logic reads.
    pub ports: BTreeSet<String>,
    /// What stands for the port in a [`ClockEvent`]: one text for the clocks that share their edges, with a blank in it,
    /// which no name of a port has.
    pub label: String,
    /// Whether it is the inverse of the clock that `label` stands for.
    pub inverted: bool,
    /// Its signal.
    sig: SigId,
}

/// The wave of a clock net, but for the enable of its gates.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Wave {
    /// The clock port that it comes from.
    pub port: String,
    /// Whether it falls when the port rises.
    pub falls: bool,
    /// The edge of the port at which the gates on the way read their enables; `None` without a gate.
    pub gate: Option<Edge>,
    /// Whether the design makes the clock; then `port` is [`MadeRoot::label`].
    pub made: bool,
}

impl MadeRoot {
    /// What a message calls it.
    pub(crate) fn shown(&self) -> String {
        match self.names.first() {
            Some(n) => format!("the made clock `{n}`"),
            None => format!("the {}", self.label),
        }
    }
}

impl Wave {
    /// Whether it is the wave `other` when the enables are equal. A clock without a gate has the enable 1, and
    /// is the wave of a gated one whose enable is always 1.
    pub(crate) fn fits(&self, other: &Wave) -> bool {
        let edges = self.gate.is_none() || other.gate.is_none() || self.gate == other.gate;
        self.port == other.port && self.falls == other.falls && edges
    }

    /// The event at which the enable is read; `None` without a gate.
    fn event(&self) -> Option<ClockEvent> {
        let (port, edge) = (self.port.clone(), self.gate?);
        Some(ClockEvent { port, edge })
    }
}

impl std::fmt::Display for Wave {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inverse = if self.falls { "the inverse of " } else { "" };
        if self.made {
            write!(f, "{inverse}the {}", self.port)?;
        } else {
            write!(f, "{inverse}`{}`", self.port)?;
        }
        match self.gate {
            None => Ok(()),
            Some(Edge::Pos) => f.write_str(" behind a gate that opens when it rises"),
            Some(Edge::Neg) => f.write_str(" behind a gate that opens when it falls"),
        }
    }
}

impl ClockNets {
    /// The clock of the run.
    #[must_use]
    pub fn spec(&self) -> &ClockSpec {
        &self.spec
    }

    /// What stands for the clock `root` in an event, whether the design makes it, and whether it is the inverse of that.
    fn place(&self, root: usize, ports: &[ClockPort]) -> Option<(String, bool, bool)> {
        match root.checked_sub(ports.len()) {
            None => Some((ports[root].port.clone(), false, false)),
            Some(k) => {
                let m = self.made.get(k)?;
                Some((m.label.clone(), true, m.inverted))
            }
        }
    }

    /// The event of register `i` of the flattened design, and whether the design makes its clock.
    fn event_of(&self, i: usize, ports: &[ClockPort]) -> Option<(ClockEvent, bool)> {
        let r = &self.flat.module.regs[i];
        let net = self.gates.as_ref()?.net(r.clk)?;
        let (port, made, inverted) = self.place(net.root, ports)?;
        let edge = turned(net.edge(r.edge), inverted);
        Some((ClockEvent { port, edge }, made))
    }

    /// The wave of bit `b` of signal `s`, when it is a clock.
    fn wave(&self, s: SigId, b: u32, ports: &[ClockPort]) -> Option<Wave> {
        let net = self.gates.as_ref()?.nets.get(&(s, b))?;
        let (port, made, inverted) = self.place(net.root, ports)?;
        Some(Wave {
            port,
            falls: net.falls != inverted,
            gate: net.gate.map(|e| turned(e, inverted)),
            made,
        })
    }

    /// The wave of each clock pin of the cells that are not modelled, by instance and pin.
    pub(crate) fn cell_clocks(&self) -> BTreeMap<(HierPath, String), Wave> {
        let ports = self.spec.ports();
        let f = &self.flat;
        { f.cell_clock.iter() }
            .filter_map(|(path, inst, pin, sig)| {
                let key = (f.inst_key(*path, inst), pin.clone());
                Some((key, self.wave(*sig, 0, &ports)?))
            })
            .collect()
    }

    /// For each clock pin of the cells that is on a made clock its position among those.
    pub(crate) fn made_of_pins(&self) -> BTreeMap<(HierPath, String), usize> {
        let (f, ports) = (&self.flat, self.spec.ports().len());
        { f.cell_clock.iter() }
            .filter_map(|(path, inst, pin, sig)| {
                let net = self.gates.as_ref()?.net(*sig)?;
                let key = (f.inst_key(*path, inst), pin.clone());
                Some((key, net.root.checked_sub(ports)?))
            })
            .collect()
    }

    /// The wave of each bit of the output ports of the top that is a clock of the run. A made clock is a value there.
    pub(crate) fn port_clocks(&self) -> BTreeMap<(String, u32), Wave> {
        let ports = self.spec.ports();
        let mut out = BTreeMap::new();
        let none = self.gates.is_none();
        for (name, sig) in self.flat.outputs.iter().filter(|_| !none) {
            for b in 0..self.flat.width(*sig) {
                if let Some(w) = self.wave(*sig, b, &ports).filter(|w| !w.made) {
                    out.insert((name.clone(), b), w);
                }
            }
        }
        out
    }

    /// Whether the top has the output port `name`.
    pub(crate) fn has_output(&self, name: &str) -> bool {
        self.flat.outputs.iter().any(|o| o.0 == name)
    }

    /// The clock ports whose level something reads.
    pub(crate) fn level_ports(&self) -> BTreeSet<String> {
        let ports = self.spec.ports();
        let levels = self.gates.iter().flat_map(|g| &g.levels);
        levels
            .filter_map(|k| Some(ports.get(*k)?.port.clone()))
            .collect()
    }

    /// The clock edges at which a gate opens whose clock something reads: the port, and `true` for the falling one.
    /// With `made` those of the made clocks.
    pub(crate) fn open_edges(&self, made: bool) -> BTreeSet<(String, bool)> {
        let ports = self.spec.ports();
        let opens = self.gates.iter().flat_map(|g| g.opens.keys());
        opens
            .filter_map(|(k, falls)| {
                let (port, is_made, inverted) = self.place(*k, &ports)?;
                (is_made == made).then_some((port, *falls != inverted))
            })
            .collect()
    }

    /// The position in the events of the run of the one at which the gates of a wave read their enables.
    fn opens(&self, of: &Wave) -> Option<u32> {
        let e = of.event()?;
        let events = self.events.as_deref().unwrap_or(&[]);
        let events = events.iter().filter(|_| !of.made);
        u32::try_from({ events }.position(|x| *x == e)?).ok()
    }

    /// Decides the events of a run on `gold` and `imp`, in the order of the clock ports with the
    /// rising edge first. An event is an edge that a register of one side is on, or for a port with
    /// clock pins of cells or clocks of output ports and no register the rising edge, which stands for
    /// both.
    ///
    /// Gives the events that a step can have any of, or none, too. There are some with several events, and with one
    /// when a register of one side has an asynchronous reset, which acts between two edges, when something reads
    /// the level of a clock, which changes between two edges, or when a design makes a clock, whose edge can come then.
    /// Without any of them nothing changes between them, and every step is the edge. In a graph from reset (`from_reset`) a port whose level is read has both edges
    /// here, because they are what changes the level.
    pub(crate) fn settle(
        gold: &mut ClockNets,
        imp: &mut ClockNets,
        from_reset: bool,
    ) -> (Vec<ClockEvent>, Vec<ClockEvent>) {
        let ports = gold.spec.ports();
        let mut used: BTreeSet<(String, bool)> = BTreeSet::new();
        let mut pins: BTreeSet<String> = BTreeSet::new();
        for n in [&*gold, &*imp] {
            let regs = (0..n.flat.module.regs.len()).filter_map(|i| n.event_of(i, &ports));
            let regs = regs.filter(|e| !e.1).map(|e| e.0);
            used.extend(regs.map(|e| (e.port, e.edge == Edge::Neg)));
            let waves = n.cell_clocks().into_values().filter(|w| !w.made);
            pins.extend(waves.map(|w| w.port));
            pins.extend(n.port_clocks().into_values().map(|w| w.port));
        }
        for p in pins {
            if !used.contains(&(p.clone(), false)) && !used.contains(&(p.clone(), true)) {
                used.insert((p, false));
            }
        }
        let levels: BTreeSet<String> = { gold.level_ports().into_iter() }
            .chain(imp.level_ports())
            .collect();
        let mut events = Vec::new();
        let mut free = Vec::new();
        for p in ports {
            for edge in [Edge::Pos, Edge::Neg] {
                let event = ClockEvent {
                    port: p.port.clone(),
                    edge,
                };
                let is_used = used.contains(&(p.port.clone(), edge == Edge::Neg));
                if is_used {
                    events.push(event.clone());
                }
                if is_used || from_reset && levels.contains(&p.port) {
                    free.push(event);
                }
            }
        }
        let is_async = |n: &ClockNets| n.flat.module.regs.iter().any(|r| r.async_rst.is_some());
        let makes = !gold.made.is_empty() || !imp.made.is_empty();
        let is_late = is_async(gold) || is_async(imp) || !levels.is_empty() || makes;
        if free.len() == 1 && !is_late {
            free.clear();
        }
        gold.events = Some(free.clone());
        imp.events = Some(free.clone());
        let gated = [&*gold, &*imp]
            .map(ClockNets::cell_clocks)
            .into_iter()
            .flatten();
        let gated: BTreeSet<_> = gated.filter(|w| w.1.gate.is_some()).map(|w| w.0).collect();
        gold.gated_pins.clone_from(&gated);
        imp.gated_pins = gated;
        (events, free)
    }

    /// For each register the position of its event in those of the run; none when every step is the one
    /// event, and for a register on a made clock.
    pub(crate) fn reg_events(&self) -> Vec<Option<u32>> {
        let events = self.events.as_deref().unwrap_or(&[]);
        let ports = self.spec.ports();
        let of = |i: usize| {
            let (e, made) = self.event_of(i, &ports).filter(|_| !events.is_empty())?;
            if made {
                return None;
            }
            u32::try_from(events.iter().position(|x| *x == e)?).ok()
        };
        (0..self.flat.module.regs.len()).map(of).collect()
    }

    /// For each register the made clock that it is on, by position in those.
    pub(crate) fn made_of_regs(&self) -> Vec<Option<usize>> {
        let ports = self.spec.ports().len();
        let net = |r: &crate::ir::Reg| self.gates.as_ref()?.net(r.clk)?.root.checked_sub(ports);
        self.flat.module.regs.iter().map(net).collect()
    }

    /// For each register whether it is on a made clock.
    pub(crate) fn on_made(&self) -> Vec<bool> {
        let ports = self.spec.ports();
        let of = |i: usize| self.event_of(i, &ports).is_some_and(|e| e.1);
        (0..self.flat.module.regs.len()).map(of).collect()
    }

    /// The module and the index in its `Module::regs` of each register of the flattened
    /// design, in register order (the order of [`Encoded::regs`]).
    #[must_use]
    pub fn reg_origins(&self) -> Vec<(ModuleId, u32)> {
        let f = &self.flat;
        f.reg_org
            .iter()
            .map(|o| (f.path_mod[o.path as usize], o.index))
            .collect()
    }

    /// The bits of the input pins of the library cells that are not modelled, with the enables of their
    /// gated clock pins (any other clock pin is no value), and of every register in order its width and
    /// whether it has an initial value.
    pub(crate) fn census(&self) -> (u64, Vec<(u32, bool)>) {
        let f = &self.flat;
        let pins: u64 = f.cell_in.iter().map(|c| u64::from(f.width(c.3))).sum();
        let pins = pins + self.gated_pins.len() as u64;
        let regs = f
            .module
            .regs
            .iter()
            .map(|r| (f.width(r.q), r.init.is_some()))
            .collect();
        (pins, regs)
    }
}

fn turned(e: Edge, inverted: bool) -> Edge {
    match (e, inverted) {
        (e, false) => e,
        (Edge::Pos, true) => Edge::Neg,
        (Edge::Neg, true) => Edge::Pos,
    }
}

/// The made clocks among `roots`, which come after the first `ports`, with the names of the nets that wiring joins to
/// each. The names say which clocks of the two designs are worth a comparison, and what a message calls them.
fn made_clocks(
    m: &Model,
    flat: &Flat,
    gates: &Gates,
    (roots, ports): (&[Root], usize),
    names: &[ClockPort],
) -> Vec<MadeRoot> {
    if roots.len() == ports {
        return Vec::new();
    }
    let mut out: Vec<MadeRoot> = Vec::new();
    for (r, k) in roots.iter().zip(0..).skip(ports) {
        let from = gates.made_from.get(&k).into_iter().flatten();
        out.push(MadeRoot {
            names: Vec::new(),
            ports: from.map(|p| names[*p].port.clone()).collect(),
            label: format!("made clock {k}"),
            inverted: false,
            sig: r.sig,
        });
    }
    let of = |s: SigId, b: u32| {
        let n = gates.nets.get(&(s, b)).filter(|n| n.is_copy())?;
        n.root.checked_sub(ports)
    };
    let nets = flop_net_names(m, flat);
    let fm = &flat.module;
    for (i, r) in fm.regs.iter().enumerate() {
        let q = flat.reg_mux[i].map_or(r.q, |(n, _)| fm.nodes[n].out);
        for b in 0..flat.width(q) {
            let Some(k) = of(q, b) else { continue };
            let path = flat.dotted(flat.reg_org[i].path);
            out[k].names.extend(match &nets[i] {
                Some((n, inverted)) => (!inverted).then(|| n.clone()),
                None => r.name.try_bit(u64::from(b)).map(|b| format!("{path}{b}")),
            });
        }
    }
    let inner = flat.inner_ports(m).into_iter();
    for (name, s) in inner.chain(flat.outputs.iter().cloned()) {
        let w = flat.width(s);
        for b in 0..w {
            let Some(k) = of(s, b) else { continue };
            // As the names of registers and nets have it.
            let path = HierPath::parse(Form::Flat, &name);
            let shown = path.map_or_else(|_| name.clone(), |p| p.display());
            out[k].names.push(bit_name(&shown, w, b));
        }
    }
    for (s, path, src) in &flat.net_bits {
        let module = &m.modules[flat.path_mod[*path as usize].index()];
        let (NameSrc::Sig(own), Some(k)) = (src, of(*s, 0)) else {
            continue;
        };
        let name = module.sigs[*own as usize].name.as_ref();
        let name = name.and_then(|n| n.try_bit(0));
        out[k]
            .names
            .extend(name.map(|n| format!("{}{n}", flat.dotted(*path))));
    }
    for m in &mut out {
        m.names.sort_by(|a, b| (a.len(), a).cmp(&(b.len(), b)));
        m.names.dedup();
    }
    out
}

/// Traces the top clock port through instance ports, identity copies and recognised clock
/// gates, and checks every register, latch and clock gate against it.
///
/// With [`ClockSpec::None`] the design must have no register, latch or clock gate.
///
/// # Errors
///
/// The diagnostics of the verifier when the model is not valid, `EQV0319` when the clock port
/// is not a one-bit input of the top module, `EQV0315` for sequential items under clock
/// `none`, and `EQV0314`, `EQV0317`, `EQV0318`, `EQV0369` and `EQV0370` for the clock rules.
pub fn clock_nets(m: &Model, clock: &ClockSpec) -> Result<ClockNets, Vec<Diagnostic>> {
    clock_nets_with(m, clock, &Rules::exact())
}

/// As [`clock_nets`], with a rule set (for the seeded mutations).
///
/// # Errors
///
/// As [`clock_nets`].
pub fn clock_nets_with(
    m: &Model,
    clock: &ClockSpec,
    rules: &Rules,
) -> Result<ClockNets, Vec<Diagnostic>> {
    clock_nets_held(m, clock, &[], rules)
}

/// As [`clock_nets_with`] with the input ports in `held` at a constant.
///
/// # Errors
///
/// As [`clock_nets`].
pub fn clock_nets_held(
    m: &Model,
    clock: &ClockSpec,
    held: &[(String, bool)],
    rules: &Rules,
) -> Result<ClockNets, Vec<Diagnostic>> {
    clock_nets_of(
        m,
        (clock, held),
        rules,
        (Side::Gold, false),
        &LeftOut::default(),
    )
}

/// As [`clock_nets_held`] for one side of a pair of designs, without the library cells that
/// `left` leaves out. With `may_make` the design can make clocks of its own (`crate::clock_gate`), which only the two
/// encodings of a pair have edges for.
pub(crate) fn clock_nets_of(
    m: &Model,
    (clock, held): (&ClockSpec, &[(String, bool)]),
    rules: &Rules,
    (side, may_make): (Side, bool),
    left: &LeftOut,
) -> Result<ClockNets, Vec<Diagnostic>> {
    verify_under(m, rules)?;
    let mut flat = flatten(m, side, left)?;
    match clock {
        ClockSpec::None => {
            let fm = &flat.module;
            let mut diags = Vec::new();
            if !fm.regs.is_empty() {
                diags.push(Diagnostic::new(
                    EQV0315,
                    format!(
                        "the clock is `none`, but the design has {} registers, the first is {}",
                        fm.regs.len(),
                        flat.reg_label(0)
                    ),
                ));
            }
            if !fm.latches.is_empty() {
                diags.push(Diagnostic::new(
                    EQV0315,
                    format!(
                        "the clock is `none`, but the design has {} latches, the first is {}",
                        fm.latches.len(),
                        flat.latch_label(0)
                    ),
                ));
            }
            if !fm.clock_gates.is_empty() {
                diags.push(Diagnostic::new(
                    EQV0315,
                    format!(
                        "the clock is `none`, but the design has {} clock gates, the first is {}",
                        fm.clock_gates.len(),
                        flat.gate_label(0)
                    ),
                ));
            }
            if let Some((path, inst, port, _)) = flat.cell_clock.first() {
                diags.push(Diagnostic::new(
                    EQV0346,
                    format!(
                        "the clock is `none`, but `{port}` of library cell instance `{}{inst}` is a clock pin",
                        flat.paths[*path as usize],
                        inst = inst.as_flat()
                    ),
                ));
            }
            if diags.is_empty() {
                Ok(ClockNets {
                    spec: clock.clone(),
                    flat,
                    roots: Vec::new(),
                    gates: None,
                    events: Some(Vec::new()),
                    gated_pins: BTreeSet::new(),
                    made: Vec::new(),
                })
            } else {
                Err(diags)
            }
        }
        ClockSpec::One { .. } | ClockSpec::Several(_) => {
            let top = &m.modules[m.top.index()];
            let mut roots = Vec::new();
            let mut diags = Vec::new();
            for c in clock.ports() {
                let port = &c.port;
                let mut inputs = top.ports.iter().filter(|p| p.dir == Dir::In);
                let Some(p) = inputs.find(|p| p.name.key() == *port) else {
                    let text = format!("the top module has no input port `{port}`");
                    diags.push(Diagnostic::new(EQV0319, text));
                    continue;
                };
                let w = top.sigs[p.sig.index()].width;
                if w != 1 {
                    diags.push(Diagnostic::new(
                        EQV0319,
                        format!(
                            "the clock port `{port}` has width {w}, but a clock is one bit: name the \
                             bit, for example `{port}[0]`"
                        ),
                    ));
                }
                let sig = flat.top_map[p.sig.index()];
                roots.push(Root::port(sig, (c.pos, c.neg)));
            }
            if !diags.is_empty() {
                return Err(diags);
            }
            let several = matches!(clock, ClockSpec::Several(_));
            let ports = roots.len();
            if may_make {
                let made = clock_gate::made_roots(&mut flat, &roots, held, rules);
                roots.extend(made);
            }
            let (mut gates, read) = clock_gate::trace(&flat, m, (&roots, may_make), held, rules)?;
            let made = made_clocks(m, &flat, &gates, (&roots, ports), &clock.ports());
            clock_gate::levels::lower(&mut flat, &mut gates, &roots, read, rules)?;
            Ok(ClockNets {
                spec: clock.clone(),
                flat,
                roots: roots.iter().map(|r| r.sig).collect(),
                gates: Some(gates),
                events: (!several).then(Vec::new),
                gated_pins: BTreeSet::new(),
                made,
            })
        }
    }
}

// ---- the encoding -----------------------------------------------------------------------------

fn refusal_diag(r: &Refusal) -> Diagnostic {
    r.diagnostic("flat design")
        .unwrap_or_else(|| Diagnostic::new(EQV0320, r.to_string()))
}

/// IEEE 1364.1-2002 5.5: a z may reach a three-state driver and nothing else, and the controls and
/// the data of a register or a latch are logic. The z map is the one of the blaster: when the
/// model has a z source, the top inputs and the outputs of library cells may be z. The
/// asynchronous reset is a node (the merge of `lower_async`) and the blaster checks it. The
/// constant reset values and the initial value are checked for a z bit directly.
///
/// At most `MAX_Z_DIAGS` items are reported, the first ones in the order of the design; the last
/// message gives the number of items that were left out.
fn z_on_inputs(
    flat: &Flat,
    made: &[MadeRoot],
    zmap: &BTreeMap<SigId, Vec<bool>>,
    pads: &BTreeMap<SigId, Vec<XLit>>,
) -> Vec<Diagnostic> {
    let fm = &flat.module;
    let mut out: Vec<Diagnostic> = Vec::new();
    let mut more = 0usize;
    // The label is built only for an item that has a z.
    let mut report = |bit: Option<usize>, what: &str, who: &dyn Fn() -> String| {
        let Some(bit) = bit else { return };
        if out.len() >= MAX_Z_DIAGS {
            more += 1;
            return;
        }
        out.push(Diagnostic::new(
            EQV0311,
            format!("{}: the {what} at bit {bit}", who()),
        ));
    };
    let sig_z = |s: SigId| zmap.get(&s).and_then(|b| b.iter().position(|z| *z));
    let const_z = |c: &Bits4| c.bits().iter().position(|b| *b == Bit4::Z);
    for (i, r) in fm.regs.iter().enumerate() {
        let who = || flat.reg_label(i);
        report(sig_z(r.d), "data may be z", &who);
        if let Some(e) = r.en {
            report(sig_z(e), "enable may be z", &who);
        }
        if let Some((s, v)) = &r.sync_rst {
            report(sig_z(*s), "synchronous reset may be z", &who);
            report(const_z(v), "synchronous reset value has a z", &who);
        }
        if let Some((_, _, v)) = &r.async_rst {
            report(sig_z(*v), "asynchronous reset value may be z", &who);
        }
        if let Some(v) = &r.init {
            report(const_z(v), "initial value has a z", &who);
        }
    }
    for (i, g) in fm.clock_gates.iter().enumerate() {
        let who = || flat.gate_label(i);
        report(sig_z(g.en), "enable may be z", &who);
        report(sig_z(g.te), "test enable may be z", &who);
    }
    for (i, l) in fm.latches.iter().enumerate() {
        report(sig_z(l.d), "data may be z", &|| flat.latch_label(i));
    }
    for m in made {
        report(sig_z(m.sig), "clock may be z", &|| m.shown());
    }
    for (path, inst, port, sig) in &flat.cell_in {
        if pads.contains_key(sig) {
            continue;
        }
        let who = || format!("{}{}", flat.paths[*path as usize], inst.as_flat());
        report(sig_z(*sig), &format!("input `{port}` may be z"), &who);
    }
    if let Some(last) = out.last_mut().filter(|_| more > 0) {
        last.message = format!("{}; and {more} more", last.message);
    }
    out
}

/// The bits that the cell inputs of the impl side read when a three-state net drives them: per
/// bit that can be z, `driven ? d : free` with a fresh free value, the reading of the format
/// page (`e ? d : free`). Only a net whose z comes from three-state drivers through copies
/// (concatenation, replication, slice, extension) and `Op::Resolve` counts; a z that passes any
/// other op keeps its refusal. The impl is two-valued, so the free value stands for whatever
/// the pad sees while nothing drives it, and the miter compares the pad against gold for every
/// such value.
///
/// Cost: one pass over the nodes to find the definitions, then a walk over the copy chain of
/// each such input (recursion depth is the length of a chain of copies), one AIG input and one
/// mux per z bit.
fn pad_inputs(
    flat: &Flat,
    values: &BTreeMap<SigId, Vec<XLit>>,
    drives: &BTreeMap<SigId, Vec<XLit>>,
    zmap: &BTreeMap<SigId, Vec<bool>>,
    aig: &mut AigBuilder,
) -> BTreeMap<SigId, Vec<XLit>> {
    let mut pads = BTreeMap::new();
    let mut def: Option<HashMap<SigId, usize>> = None;
    let mut ok: HashMap<SigId, bool> = HashMap::new();
    for (_, _, _, sig) in &flat.cell_in {
        let (Some(z), Some(dr), Some(v)) = (zmap.get(sig), drives.get(sig), values.get(sig)) else {
            continue;
        };
        if pads.contains_key(sig) || !z.iter().any(|b| *b) {
            continue;
        }
        let def = def.get_or_insert_with(|| {
            flat.module
                .nodes
                .iter()
                .enumerate()
                .map(|(i, n)| (n.out, i))
                .collect()
        });
        if !driver_chain(&flat.module, def, zmap, *sig, &mut ok) {
            continue;
        }
        let mut g = G::new(aig);
        let bits = v
            .iter()
            .enumerate()
            .map(|(j, b)| {
                if z.get(j).copied().unwrap_or(false) && j < dr.len() {
                    let free = g.free();
                    XLit {
                        v: g.mux(dr[j].v, b.v, free),
                        x: Lit::FALSE,
                    }
                } else {
                    *b
                }
            })
            .collect();
        pads.insert(*sig, bits);
    }
    pads
}

/// Whether every z bit of `sig` comes from a three-state driver through copies and resolution.
fn driver_chain(
    m: &Module,
    def: &HashMap<SigId, usize>,
    zmap: &BTreeMap<SigId, Vec<bool>>,
    sig: SigId,
    memo: &mut HashMap<SigId, bool>,
) -> bool {
    if zmap.get(&sig).is_none_or(|z| !z.iter().any(|b| *b)) {
        return true;
    }
    if let Some(r) = memo.get(&sig) {
        return *r;
    }
    let r = match def.get(&sig).map(|i| &m.nodes[*i]) {
        Some(n) => match &n.op {
            Op::Tristate { .. } | Op::Resolve => true,
            Op::Concat | Op::Repl(_) | Op::Slice { .. } | Op::Ext { .. } => {
                n.args.iter().all(|a| driver_chain(m, def, zmap, *a, memo))
            }
            _ => false,
        },
        None => false,
    };
    memo.insert(sig, r);
    r
}

/// The most items that `z_on_inputs` reports.
const MAX_Z_DIAGS: usize = 16;

/// The message of a refusal at a node of the flattened design, with the label of the node and not
/// its position in the list that the blaster was given.
fn refusal_text(flat: &Flat, node: usize, r: &Refusal) -> String {
    let label = flat.node_label(node);
    match r {
        Refusal::ZOperand { bit, .. }
            if matches!(flat.node_kind[node], NodeKind::AsyncReset(_)) =>
        {
            format!("{label} may be z at bit {bit}")
        }
        _ => r.describe(&label),
    }
}

fn one(d: Diagnostic) -> Vec<Diagnostic> {
    vec![d]
}

/// The control as it is for `High`, inverted for `Low`.
fn active(s: XLit, level: Level) -> XLit {
    match level {
        Level::High => s,
        Level::Low => XLit { v: !s.v, x: s.x },
    }
}

/// Whether the seeded fault that reads the enable of a clock at a pin or a port as 1 is on.
#[cfg(feature = "mutation-controls")]
fn drops_enable(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::ClockEnableDropped)
}

#[cfg(not(feature = "mutation-controls"))]
fn drops_enable(_rules: &Rules) -> bool {
    false
}

#[cfg(feature = "mutation-controls")]
fn all_x(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::ResetXMakesAllX)
}

#[cfg(not(feature = "mutation-controls"))]
fn all_x(_rules: &Rules) -> bool {
    false
}

#[cfg(feature = "mutation-controls")]
fn x_reset_ignored(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::AsyncResetOnXIgnored)
}

#[cfg(not(feature = "mutation-controls"))]
fn x_reset_ignored(_rules: &Rules) -> bool {
    false
}

/// The start of the value and x latches of an unreset gold bit: free and 0 (rule "free start"),
/// or the start of a seeded fault.
#[cfg(feature = "mutation-controls")]
fn unreset_gold_start(rules: &Rules) -> (Init, Init) {
    match rules.mutation() {
        Some(crate::rules::Mutation::UnresetGoldStartsZero) => (Init::Zero, Init::Zero),
        Some(crate::rules::Mutation::UnresetGoldStartsX) => (Init::Zero, Init::One),
        _ => (Init::Free, Init::Zero),
    }
}

#[cfg(not(feature = "mutation-controls"))]
fn unreset_gold_start(_rules: &Rules) -> (Init, Init) {
    (Init::Free, Init::Zero)
}

/// The asynchronous reset control: an x reset counts as not active under the seeded fault.
fn async_ctl(g: &mut G<'_>, rules: &Rules, sel: XLit) -> XLit {
    if x_reset_ignored(rules) {
        XLit {
            v: g.and(sel.v, !sel.x),
            x: Lit::FALSE,
        }
    } else {
        sel
    }
}

/// `sel ? a : b` per bit, with an x select giving the merge: a bit is defined only where `a`
/// and `b` are defined and equal (IEEE 1800-2023 11.4.11, Table 11-20). The value rail is the
/// mux of the value rails, as for a conditional of the logic blaster.
fn mux_x(g: &mut G<'_>, rules: &Rules, sel: XLit, a: &[XLit], b: &[XLit]) -> Vec<XLit> {
    a.iter()
        .zip(b)
        .map(|(a, b)| {
            let v = g.mux(sel.v, a.v, b.v);
            let inner = g.mux(sel.v, a.x, b.x);
            let x = if sel.x == Lit::FALSE {
                inner
            } else if all_x(rules) {
                g.mux(sel.x, Lit::TRUE, inner)
            } else {
                let diff = if mutated(*rules, Hook::CondOnXIgnoresArms) {
                    Lit::FALSE
                } else {
                    g.xor(a.v, b.v)
                };
                let any = g.or(a.x, b.x);
                let merge = g.or(any, diff);
                g.mux(sel.x, merge, inner)
            };
            XLit { v, x }
        })
        .collect()
}

struct State {
    /// The stored value, bit 0 first.
    stored: Vec<XLit>,
    /// The latches behind it: value and, in the dual encoding, x.
    ids: Vec<(LatchId, Option<LatchId>)>,
}

/// The names of the latches of a register: `<name>[<bit>]` with the text of the whole name, `<name>`
/// for one bit. A name with several items has the declared name of each bit instead: a memory of
/// the Word IR has an item for each row, and its whole name for each bit would take rows times bits.
enum Labels {
    Whole(String, u32),
    Bits(String, Vec<String>),
}

impl Labels {
    /// The labels of register `r` of `width` bits under the path `prefix`; `index` is its place
    /// in its module, for a register without a name.
    fn new(r: &crate::ir::Reg, prefix: &str, index: u32, width: u32) -> Labels {
        if r.name.0.is_empty() {
            return Labels::Whole(format!("{prefix}reg{index}"), width);
        }
        if r.name.0.len() > 1
            && let Some(bits) = r.name.bit_names().filter(|b| b.len() == width as usize)
        {
            return Labels::Bits(prefix.to_owned(), bits);
        }
        Labels::Whole(format!("{prefix}{}", r.name), width)
    }

    fn bit(&self, i: usize) -> String {
        match self {
            Labels::Whole(name, 1) => name.clone(),
            Labels::Whole(name, _) => format!("{name}[{i}]"),
            Labels::Bits(prefix, bits) => format!("{prefix}{}", bits[i]),
        }
    }

    /// The name of the shared start of bit `i`, with the number of the bit also for one bit.
    fn start(&self, i: usize) -> String {
        match self {
            Labels::Whole(name, _) => format!("start.{name}[{i}]"),
            Labels::Bits(..) => format!("start.{}", self.bit(i)),
        }
    }
}

fn reg_state(
    aig: &mut AigBuilder,
    enc: Encoding,
    rules: &Rules,
    label: &Labels,
    width: u32,
    init: Option<&Bits4>,
    one_step: bool,
) -> State {
    let mut stored = Vec::new();
    let mut ids = Vec::new();
    for i in 0..width as usize {
        let bit = init.and_then(|b| b.bits().get(i).copied());
        let name = label.bit(i);
        let (vi, xi) = match (enc, bit) {
            (Encoding::Dual, Some(Bit4::Zero)) if one_step => (Init::Zero, None),
            (Encoding::Dual, Some(Bit4::One)) if one_step => (Init::One, None),
            (Encoding::Dual, _) if one_step => (Init::Free, None),
            (Encoding::Dual, None) => {
                let (v, x) = unreset_gold_start(rules);
                (v, Some(x))
            }
            (Encoding::Dual, Some(Bit4::Zero)) => (Init::Zero, Some(Init::Zero)),
            (Encoding::Dual, Some(Bit4::One)) => (Init::One, Some(Init::Zero)),
            (Encoding::Dual, Some(Bit4::X | Bit4::Z)) => (Init::Zero, Some(Init::One)),
            (Encoding::Two, None | Some(Bit4::X | Bit4::Z)) => (Init::Free, None),
            (Encoding::Two, Some(Bit4::Zero)) => (Init::Zero, None),
            (Encoding::Two, Some(Bit4::One)) => (Init::One, None),
        };
        let v = aig.latch(name.clone(), vi);
        let x = xi.map(|xi| aig.latch(format!("{name}.x"), xi));
        stored.push(XLit {
            v: aig.latch_lit(v),
            x: x.map_or(Lit::FALSE, |x| aig.latch_lit(x)),
        });
        ids.push((v, x));
    }
    State { stored, ids }
}

/// Encodes the design into `aig`, one step per clock cycle, and returns the bits of the signals
/// of the top module.
///
/// With [`ClockSpec::None`] the design is purely combinational. Otherwise every register
/// becomes AIG latches (dual: a value latch and an x latch; two: value latches; without `init`
/// a value latch is free and an x latch starts at 0), and the clock enables of recognised clock
/// gates become enables of the registers they clock.
///
/// The AIG inputs are created in this order: the input ports of the top module except the clock,
/// in port order, bit 0 first, named `port` or `port[i]`; then the outputs of library cell
/// instances in the order of the flattened design, named `<path><inst>.<port>` or
/// `<path><inst>.<port>[i]` (`<path>` is the instance path with a `/` after each name); then the
/// free values that the blasters add (a `Free` node, an x bit of a constant in the two-valued
/// encoding), named `free<n>`. The clock port and the clock nets have no value.
///
/// A cell output is an unconstrained, defined value in each step in both encodings. `one_clock`
/// makes a fresh free input for it on each call; only [`one_clock_shared`] shares it between two
/// sides, and the miter that does so also checks the cell inputs of both sides for equality.
///
/// # Errors
///
/// `EQV0311`, `EQV0313` and `EQV0320` for the refusals of the blasters, `EQV0322` for a
/// combinational loop through an asynchronous reset, and `EQV0320` when `nets` is not the trace
/// of `m`.
pub fn one_clock(
    m: &Model,
    nets: &ClockNets,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
) -> Result<Blasted, Vec<Diagnostic>> {
    encode(m, nets, enc, rules, aig, None).map(|e| Blasted {
        sigs: e.sigs,
        drives: e.drives,
    })
}

/// As [`one_clock`] for one side of a miter: the top inputs and the outputs of library cells
/// are taken from `shared` when it holds their name and are added to it when it does not, so
/// that the two sides of a miter read the same AIG inputs. The free values of the blasters are
/// never shared. Besides the bits of the top signals the result holds the pins of the library
/// cell instances, the latches of every register with the declared name of each bit, and the
/// bits of every signal of the flattened design.
///
/// The extra tables cost one entry per signal bit, one name per named register bit and one pin
/// per cell pin: linear in the flattened design.
///
/// # Errors
///
/// As [`one_clock`].
pub fn one_clock_shared(
    m: &Model,
    nets: &ClockNets,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
    shared: &mut Shared,
) -> Result<Encoded, Vec<Diagnostic>> {
    encode(m, nets, enc, rules, aig, Some(shared))
}

/// The AIG inputs that the two sides of a miter share. A top input is keyed by the text of its
/// port name and its bit, the output of a library cell by its instance (path and name), its pin
/// and its bit. The keys are tuples, so two ports whose rendered bit names agree (`a` of two
/// bits and `a[0]`) never meet.
#[derive(Clone, Default, Debug)]
pub struct Shared {
    top: BTreeMap<(String, u32), Lit>,
    cells: BTreeMap<(HierPath, String, u32), Lit>,
    starts: Starts,
    /// The undefined bits of the gold side, for the encoding of one step ([`Shared::one_step`]).
    fills: Option<Fills>,
    /// The gold register bits (register, bit) that read as x in the encoding of one step.
    stuck: BTreeSet<(u32, u32)>,
    /// For each event of a run with several the literal that is 1 when it happens.
    ticks: Vec<Lit>,
    /// For each clock port whose level something reads the literal of it.
    levels: BTreeMap<String, Lit>,
    /// For each edge of [`ClockNets::open_edges`] the literal that is 1 when a latch still follows its enable.
    opens: BTreeMap<(String, bool), Lit>,
    /// For each edge of a made clock, rising with `false`, the literal that is 1 when it comes.
    made: BTreeMap<(String, bool), Lit>,
    /// Whether the encoding keeps the bits of what the caller compares only ([`Shared::ports_only`]).
    ports_only: bool,
}

/// The paired starts of a miter (rule "paired start"): a register bit of this side that is
/// paired reads the shared start input in step 0 instead of its latch.
#[derive(Clone, Default, Debug)]
struct Starts {
    /// The literal that is 1 in step 0 only; `None` without paired starts.
    first: Option<Lit>,
    /// The paired bits of the side being encoded: (register, bit) to the impl bit that keys the
    /// shared input, and whether the start is the complement.
    side: BTreeMap<(u32, u32), ((u32, u32), bool)>,
    /// The shared start input of each paired impl bit.
    inputs: BTreeMap<(u32, u32), Lit>,
    /// The paired bits of `side` that the encoding met.
    used: usize,
}

impl Shared {
    /// An empty table.
    #[must_use]
    pub fn new() -> Shared {
        Shared::default()
    }

    /// An empty table for the encoding of one step from any state. A gold register then has no
    /// x rail: it holds a 0 or a 1, and the x of its next value is only reported
    /// ([`RegBit::undefined`]). Each undefined bit that gold makes is a free input
    /// ([`crate::blast::fill`]). The bits in `stuck` (register, bit) read as x.
    #[must_use]
    pub fn one_step(stuck: BTreeSet<(u32, u32)>) -> Shared {
        Shared {
            fills: Some(Fills::default()),
            stuck,
            ..Shared::default()
        }
    }

    /// The encoding keeps the bits of the ports, the pins and the registers only: [`Encoded::all`] is empty, and
    /// [`Encoded::sigs`] has the ports of the top module only. The graph is the same.
    #[must_use]
    pub fn ports_only(self) -> Shared {
        Shared {
            ports_only: true,
            ..self
        }
    }

    /// Sets the literals of the events of the run, in their order.
    pub(crate) fn set_ticks(&mut self, ticks: Vec<Lit>) {
        self.ticks = ticks;
    }

    /// Sets the levels of the clock ports that the side encoded next reads.
    pub(crate) fn set_levels(
        &mut self,
        levels: BTreeMap<String, Lit>,
        opens: BTreeMap<(String, bool), Lit>,
    ) {
        self.levels = levels;
        self.opens = opens;
    }

    /// Sets the literals of the edges of the made clocks that the side encoded next has.
    pub(crate) fn set_made(&mut self, made: BTreeMap<(String, bool), Lit>) {
        self.made = made;
    }

    /// The undefined bits of the gold side encoded with [`Shared::one_step`].
    #[must_use]
    pub fn take_fills(&mut self) -> Fills {
        self.fills.take().unwrap_or_default()
    }

    /// Sets the paired starts of the side encoded next: each entry maps a (register, bit) of
    /// this side (registers in the order of the flattened design) to the impl bit whose start
    /// it shares and whether it takes the complement. `first` is 1 in step 0 only.
    pub fn set_starts(&mut self, first: Lit, side: BTreeMap<(u32, u32), ((u32, u32), bool)>) {
        self.starts.first = Some(first);
        self.starts.side = side;
        self.starts.used = 0;
    }

    /// The shared start input of each paired impl bit, by (register, bit) of impl.
    #[must_use]
    pub fn start_inputs(&self) -> &BTreeMap<(u32, u32), Lit> {
        &self.starts.inputs
    }

    /// How many paired bits of the side set by [`Shared::set_starts`] the last encoding met.
    #[must_use]
    pub fn starts_used(&self) -> usize {
        self.starts.used
    }

    /// Binds bit `bit` of the top input `port` to `lit`.
    ///
    /// # Errors
    ///
    /// `EQV0320` when the bit is bound already: two ports would share a literal.
    pub fn bind_top(&mut self, port: &str, bit: u32, lit: Lit) -> Result<(), Vec<Diagnostic>> {
        match self.top.entry((port.to_owned(), bit)) {
            std::collections::btree_map::Entry::Vacant(v) => {
                v.insert(lit);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => Err(one(Diagnostic::new(
                EQV0320,
                format!("the top input `{port}` bit {bit} is bound twice in the shared table"),
            ))),
        }
    }
}

/// The name of the input that is the level of the clock port `port`.
pub(crate) fn level_name(port: &str) -> String {
    format!("level {port}")
}

/// The name of the input that says whether a latch still follows its enable at an edge ([`ClockNets::open_edges`]).
pub(crate) fn open_name((port, falls): &(String, bool)) -> String {
    let edge = if *falls { "negedge" } else { "posedge" };
    format!("open {edge} {port}")
}

/// The name of bit `i` of a top input or a cell pin of `width` bits: `base` for one bit,
/// else `base[i]`.
#[must_use]
pub fn bit_name(base: &str, width: u32, i: u32) -> String {
    if width == 1 {
        base.to_owned()
    } else {
        format!("{base}[{i}]")
    }
}

/// One pin of a library cell instance, with its bits in the encoding of one side.
#[derive(Clone, Debug)]
pub struct CellPin {
    /// The instance: its path with a `/` after each name, then the instance name.
    pub inst: String,
    /// The instance path, see [`CellPinInfo::key`].
    pub key: HierPath,
    /// The pin, by the text of its name.
    pub port: String,
    /// The direction of the pin on the cell.
    pub dir: Dir,
    /// The bits, bit 0 first. An output pin holds the shared input of each bit, a clock pin behind a clock
    /// gate the enable of its clock.
    pub bits: Vec<XLit>,
    /// For such a clock pin the event at which the gate reads the enable, by position in those of the run; none
    /// when every step is one event, or no register waits for this one.
    pub edge: Option<u32>,
    /// The same for a clock pin on a made clock: the literal of the edge.
    pub made_edge: Option<Lit>,
    /// Whether the bits are no pin of the instance but a comparison of made clocks (`crate::miter`).
    pub is_made: bool,
}

/// One bit of a register: its declared name and its latches.
#[derive(Clone, Debug)]
pub struct RegBit {
    /// The absolute declared name, such as `u0.q[7]`, without the name of the top module; `None`
    /// when the register has no declared name.
    pub name: Option<String>,
    /// The absolute name of the bit in the packed vector of a register of a packed struct type
    /// (`u0.s_q[6]` for `u0.s_q[31:0].cause[6]`, [`crate::name::RegName::flat_bit`]); `None` for any
    /// other register.
    pub flat: Option<String>,
    /// Whether `name` names the complement of the stored value: the flop is read through an
    /// inverted output.
    pub inverted: bool,
    /// The latch of the value.
    pub value: LatchId,
    /// The latch of the x rail (dual encoding).
    pub x: Option<LatchId>,
    /// The x of the next value of a gold bit without an x latch ([`Shared::one_step`]); 0 for
    /// every other bit.
    pub undefined: Lit,
    /// 1 where the asynchronous reset is active, or may be; 0 without one.
    pub(crate) reset: Lit,
    /// In the graph of one step, with one clock that a step can be without: what a step with the edge makes,
    /// and what one without it needs. The latch has the first as its next value.
    pub(crate) rest: Option<RestBit>,
}

/// A register bit in the graph of one step whose clock is the only one ([`RegBit::rest`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct RestBit {
    /// The next value in a step with the edge.
    pub(crate) edge: XLit,
    /// The asynchronous reset and its value, when there is one.
    arst: Option<(XLit, XLit)>,
    stored: XLit,
    /// Whether the register is on a made clock. Then a step without the edge of the one clock is like one with it.
    on_made: bool,
}

impl RestBit {
    /// The next value in a step without the edge, which only an asynchronous reset changes, and the one in any
    /// step, with the edge when `tick` is 1.
    pub(crate) fn split(&self, b: &mut AigBuilder, rules: &Rules, tick: Lit) -> [XLit; 2] {
        if self.on_made {
            return [self.edge; 2];
        }
        let mut g = G::new(b);
        let mut mux = |s: XLit, t: XLit, e: XLit| mux_x(&mut g, rules, s, &[t], &[e])[0];
        let rest = match self.arst {
            Some((sel, v)) => mux(sel, v, self.stored),
            None => self.stored,
        };
        [rest, mux(XLit::defined(tick), self.edge, rest)]
    }
}

/// What [`one_clock_shared`] returns.
#[derive(Clone, Debug)]
pub struct Encoded {
    /// The bits of the signals of the top module. A signal inside a fused sum (`blast::fuse`)
    /// has no entry: only the root of the tree, and the signals that something else reads,
    /// have bits.
    pub sigs: BTreeMap<SigId, Vec<XLit>>,
    /// The drive of the bits of the top signals that a three-state driver drives, or that copy
    /// such a signal (see [`Blasted::drives`]). A signal with no entry is driven in every bit.
    pub drives: BTreeMap<SigId, Vec<XLit>>,
    /// The pins of the library cell instances, inputs first, in the order of the flattened
    /// design. Empty for [`one_clock`].
    pub cells: Vec<CellPin>,
    /// For each bit of an output port that is a clock behind a gate the event at which the gate reads the enable,
    /// as in [`CellPin::edge`]. The bit has the enable of the clock in [`Encoded::sigs`].
    pub port_edges: BTreeMap<(SigId, u32), u32>,
    /// The bits of the ports of the modules below the top, by the instance path and the port. They are made
    /// for the graph of one step only and say which signals of the two sides can be one; nothing rests
    /// on them. A port has bits here that mean nothing when nothing reads them.
    pub ports: BTreeMap<String, Vec<XLit>>,
    /// The bits of every register of the flattened design, in register order.
    pub regs: Vec<Vec<RegBit>>,
    /// The bits of every signal of the flattened design that has bits, in signal order; a
    /// signal inside a fused sum (`blast::fuse`) has none.
    pub all: Vec<XLit>,
    /// The value of each made clock, in the order of the clock nets.
    pub made: Vec<XLit>,
}

/// One pin of a library cell instance of the flattened design, before encoding.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CellPinInfo {
    /// The instance for messages: its path with a `/` after each name, then the instance name.
    pub inst: String,
    /// The instance path (the path of the enclosing instances, then the instance name): the key
    /// of the pairing, which no character of a name can confuse.
    pub key: HierPath,
    /// The ordinal of the instance in the flattened design.
    pub ordinal: u32,
    /// The pin, by the text of its name.
    pub port: String,
    /// The direction of the pin on the cell.
    pub dir: Dir,
    /// The number of bits.
    pub width: u32,
    /// The library cell the instance stands for.
    pub cell: Arc<str>,
}

impl ClockNets {
    /// The library cell instances of the flattened design: the key of the pairing, the library
    /// cell and the instance for messages. An instance without a connected pin is one of them.
    pub(crate) fn cell_instances(&self) -> Vec<(HierPath, Arc<str>, String)> {
        let f = &self.flat;
        let one = |(path, inst, cell): &(u32, HierPath, Arc<str>)| {
            let text = format!("{}{}", f.paths[*path as usize], inst.as_flat());
            (f.inst_key(*path, inst), cell.clone(), text)
        };
        f.cells.iter().map(one).collect()
    }

    /// The pins of the library cell instances of the flattened design, inputs first, then the
    /// outputs, then the clock pins (as inputs: the pairing compares them by name, though they
    /// are no property), in the order of the flattened design.
    #[must_use]
    pub fn cell_pins(&self) -> Vec<CellPinInfo> {
        let f = &self.flat;
        let one =
            |c: &(u32, HierPath, String, SigId), kind: &Arc<str>, ord: u32, d: Dir| CellPinInfo {
                inst: format!("{}{}", f.paths[c.0 as usize], c.1.as_flat()),
                key: f.inst_key(c.0, &c.1),
                ordinal: ord,
                port: c.2.clone(),
                dir: d,
                width: f.width(c.3),
                cell: kind.clone(),
            };
        f.cell_in
            .iter()
            .zip(&f.cell_in_kind)
            .zip(&f.cell_in_ord)
            .map(|((c, k), o)| one(c, k, *o, Dir::In))
            .chain(
                f.cell_out
                    .iter()
                    .zip(&f.cell_out_kind)
                    .zip(&f.cell_out_ord)
                    .map(|((c, k), o)| one(c, k, *o, Dir::Out)),
            )
            .chain(
                f.cell_clock
                    .iter()
                    .zip(&f.cell_clock_kind)
                    .zip(&f.cell_clock_ord)
                    .map(|((c, k), o)| one(c, k, *o, Dir::In)),
            )
            .collect()
    }
}

/// Rule "paired start": a paired bit of register `ri` reads `first ? start : latch`, where
/// `start` is the shared input of its impl bit (complemented when the pair says so). Its latch
/// keeps its own start, which no step reads. A paired register must have a free start
/// (`EQV0340`).
fn pair_starts(
    sh: &mut Shared,
    aig: &mut AigBuilder,
    flat: &Flat,
    ri: usize,
    r: &crate::ir::Reg,
    label: &Labels,
    st: &mut State,
) -> Result<(), Vec<Diagnostic>> {
    let Some(first) = sh.starts.first else {
        return Ok(());
    };
    let reg = u32::try_from(ri).unwrap_or(u32::MAX);
    for (k, bit) in st.stored.iter_mut().enumerate() {
        let kb = u32::try_from(k).unwrap_or(u32::MAX);
        let Some(&(key, inverted)) = sh.starts.side.get(&(reg, kb)) else {
            continue;
        };
        if r.init.is_some() {
            return Err(one(Diagnostic::new(
                EQV0340,
                format!(
                    "{}: bit {k} is in a start pair, but the register has an initial value",
                    flat.reg_label(ri)
                ),
            )));
        }
        sh.starts.used += 1;
        let start = *sh
            .starts
            .inputs
            .entry(key)
            .or_insert_with(|| aig.input(label.start(k)));
        let start = if inverted { !start } else { start };
        let a = aig.and(first, start);
        let b = aig.and(!first, bit.v);
        bit.v = !aig.and(!a, !b);
    }
    Ok(())
}

fn take_top(
    shared: &mut Option<&mut Shared>,
    aig: &mut AigBuilder,
    port: &str,
    bit: u32,
    name: String,
) -> Lit {
    let Some(sh) = shared else {
        return aig.input(name);
    };
    let key = (port.to_owned(), bit);
    if let Some(l) = sh.top.get(&key) {
        return *l;
    }
    let l = aig.input(name);
    sh.top.insert(key, l);
    l
}

fn take_cell(
    shared: &mut Option<&mut Shared>,
    aig: &mut AigBuilder,
    key: (HierPath, &str, u32),
    name: String,
) -> Lit {
    let Some(sh) = shared else {
        return aig.input(name);
    };
    let key = (key.0, key.1.to_owned(), key.2);
    if let Some(l) = sh.cells.get(&key) {
        return *l;
    }
    let l = aig.input(name);
    sh.cells.insert(key, l);
    l
}

/// Whether this is the graph of one step with one clock that a step can be without. Its registers have the logic of
/// a step with the edge, as when every step has it, and [`crate::step::one_step`] adds the other steps at the end.
/// So every variable of that logic has the number that it has without them.
fn is_apart(nets: &ClockNets, shared: Option<&Shared>) -> bool {
    let is_one = nets.events.as_ref().is_some_and(|e| e.len() == 1);
    is_one && shared.is_some_and(|s| s.fills.is_some())
}

/// For each register the literal that is 1 when its clock has its edge: constant 1 in a run in which
/// every step is the one event, and where the steps without it are added later ([`is_apart`]).
fn reg_ticks(nets: &ClockNets, shared: Option<&Shared>) -> Result<Vec<Lit>, Vec<Diagnostic>> {
    let bad = |why: &str| one(Diagnostic::new(EQV0320, why.to_owned()));
    let events = nets.events.as_ref();
    let events = events.ok_or_else(|| bad("the events of the clocks are not decided"))?;
    let ports = nets.spec.ports();
    let made = |i: usize| -> Option<Result<Lit, Vec<Diagnostic>>> {
        let (e, _) = nets.event_of(i, &ports).filter(|e| e.1)?;
        let l = shared.and_then(|s| s.made.get(&(e.port, e.edge == Edge::Neg)));
        Some(
            l.copied()
                .ok_or_else(|| bad("the edge of a made clock has no literal")),
        )
    };
    if events.is_empty() || is_apart(nets, shared) {
        let regs = 0..nets.flat.module.regs.len();
        return regs.map(|i| made(i).unwrap_or(Ok(Lit::TRUE))).collect();
    }
    let lits = shared.map_or(&[][..], |s| &s.ticks);
    if lits.len() != events.len() {
        return Err(bad("the edges of the clocks have no literals"));
    }
    { nets.reg_events().into_iter().enumerate() }
        .map(|(i, e)| {
            if let Some(l) = made(i) {
                return l;
            }
            let l = e.and_then(|e| lits.get(e as usize)).copied();
            l.ok_or_else(|| bad("the clock of a register is no clock of the run"))
        })
        .collect()
}

fn encode(
    m: &Model,
    nets: &ClockNets,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
    mut shared: Option<&mut Shared>,
) -> Result<Encoded, Vec<Diagnostic>> {
    let flat = &nets.flat;
    let fm = &flat.module;
    if m.modules
        .get(m.top.index())
        .is_none_or(|t| t.sigs.len() != flat.top_map.len())
    {
        return Err(one(Diagnostic::new(
            EQV0320,
            "the clock nets belong to another model",
        )));
    }
    let empty = Gates::default();
    let gates = nets.gates.as_ref().unwrap_or(&empty);
    let ticks = reg_ticks(nets, shared.as_deref())?;

    // Inputs.
    let mut values: BTreeMap<SigId, Vec<XLit>> = BTreeMap::new();
    for (name, sig) in &flat.inputs {
        if nets.roots.contains(sig) {
            continue;
        }
        let w = flat.width(*sig);
        let bits = (0..w)
            .map(|i| {
                let n = bit_name(name, w, i);
                XLit::defined(take_top(&mut shared, aig, name, i, n))
            })
            .collect();
        values.insert(*sig, bits);
    }

    // The levels of the clocks that something reads.
    let ports = nets.spec.ports();
    let mut levels: HashSet<SigId> = HashSet::new();
    for k in &gates.levels {
        let port = &ports[*k].port;
        let given = shared.as_ref().map(|s| s.levels.get(port).copied());
        let level = match given {
            None => aig.input(level_name(port)),
            Some(Some(l)) => l,
            Some(None) => {
                let text = format!("the level of the clock `{port}` has no value");
                return Err(one(Diagnostic::new(EQV0320, text)));
            }
        };
        values.insert(nets.roots[*k], vec![XLit::defined(level)]);
        levels.insert(nets.roots[*k]);
    }
    for ((k, falls), s) in &gates.opens {
        let Some((port, _, inverted)) = nets.place(*k, &ports) else {
            continue;
        };
        let at = (port, *falls != inverted);
        let given = shared.as_ref().map(|s| s.opens.get(&at).copied());
        let open = match given {
            None => aig.input(open_name(&at)),
            Some(Some(l)) => l,
            Some(None) => {
                let text = format!("the edge of the clock `{}` has no value", at.0);
                return Err(one(Diagnostic::new(EQV0320, text)));
            }
        };
        values.insert(*s, vec![XLit::defined(open)]);
        levels.insert(*s);
    }

    // The outputs of library cell instances are free values.
    for (path, inst, port, sig) in &flat.cell_out {
        let w = flat.width(*sig);
        let inst_key = flat.inst_key(*path, inst);
        let full = format!("{}{}", flat.paths[*path as usize], inst.as_flat());
        let bits = (0..w)
            .map(|i| {
                let n = bit_name(&format!("{full}.{port}"), w, i);
                let key = (inst_key.clone(), port.as_str(), i);
                XLit::defined(take_cell(&mut shared, aig, key, n))
            })
            .collect();
        values.insert(*sig, bits);
    }

    // Register state: the stored value of every register is an input of the nodes.
    let one_step = enc == Encoding::Dual && shared.as_ref().is_some_and(|s| s.fills.is_some());
    let mut states: Vec<State> = Vec::with_capacity(fm.regs.len());
    let mut stored: HashSet<SigId> = HashSet::new();
    for (i, r) in fm.regs.iter().enumerate() {
        let o = flat.reg_org[i];
        let prefix = &flat.paths[o.path as usize];
        let label = Labels::new(r, prefix, o.index, flat.width(r.q));
        states.push(reg_state(
            aig,
            enc,
            rules,
            &label,
            flat.width(r.q),
            r.init.as_ref(),
            one_step,
        ));
        if let Some(sh) = shared.as_deref().filter(|_| one_step) {
            let reg = u32::try_from(i).unwrap_or(u32::MAX);
            for (b, k) in states[i].stored.iter_mut().zip(0..) {
                if sh.stuck.contains(&(reg, k)) {
                    b.x = Lit::TRUE;
                }
            }
        }
        if let Some(sh) = shared.as_deref_mut() {
            pair_starts(sh, aig, flat, i, r, &label, &mut states[i])?;
        }
        values.insert(r.q, states[i].stored.clone());
        stored.insert(r.q);
    }

    // Wiring can have other bits beside a clock. A clock has no value, and the trace has checked that nothing
    // reads its bits there, so they are free inputs of this side alone: a claim that did read one would fail.
    for s in &gates.beside {
        let bit = |b| XLit::defined(aig.input(format!("unread_clock_{}_{b}", s.0)));
        values.insert(*s, (0..flat.width(*s)).map(bit).collect());
    }

    // Combinational nodes in one topological pass. The output of a register with an
    // asynchronous reset is the merge node of `lower_async`, so the nodes that read it and the
    // z and x-label analysis of the blaster see it like any other node.
    // The bits that may be z: when the model has a z source, the top inputs and the outputs of
    // library cells. A register or a latch never holds a z, because a z on its data is refused
    // below.
    let mut input_z: BTreeMap<SigId, Vec<bool>> = BTreeMap::new();
    if m.has_z_constant_source() {
        let is_plain = |s: &&SigId| !stored.contains(s) && !levels.contains(s);
        for s in values.keys().filter(is_plain) {
            input_z.insert(*s, vec![true; flat.width(*s) as usize]);
        }
    }
    let drives: BTreeMap<SigId, Vec<XLit>>;
    // Impl only: a library cell input (a pad) that a three-state net drives reads the value
    // `driven ? d : free`, see `pad_inputs`.
    let mut pads: BTreeMap<SigId, Vec<XLit>> = BTreeMap::new();
    // The flat node of each node of `sub`; `fold_wiring` appends nodes for the node they
    // replace.
    let mut live: Vec<usize> = (0..fm.nodes.len())
        .filter(|i| !gates.skip_node.get(*i).copied().unwrap_or(false))
        .collect();
    let mut external = external_reads(flat, fm, &live);
    external.extend(gates.late_regs.values().chain(gates.late.values()));
    external.extend(nets.made.iter().map(|m| m.sig));
    external.sort_unstable();
    external.dedup();
    let is_small = shared.as_deref().is_some_and(|s| s.ports_only);
    let keep = is_small.then(|| [external.as_slice(), flat.port_sigs.as_slice()].concat());
    if !rules.read_bits_only() {
        external.extend(flat.net_bits.iter().map(|x| x.0));
        external.sort_unstable();
        external.dedup();
    }
    {
        let mut sub = fm.clone();
        sub.nodes = live.iter().map(|i| fm.nodes[*i].clone()).collect();
        sub.regs.clear();
        sub.latches.clear();
        sub.clock_gates.clear();
        fold_wiring(&mut sub, &mut live, &values, &input_z)
            .and_then(|()| unroll_cycles(&mut sub, &mut live, &values, rules))
            .map(|()| {
                if rules.read_bits_only() {
                    fold_known(&mut sub, &input_z, rules);
                }
            })
            .map_err(|e| {
                let d = refusal_diag(&e);
                match &e {
                    Refusal::ZOperand { node, .. } => match live.get(*node) {
                        Some(i) => one(d.with_message(refusal_text(flat, *i, &e))),
                        None => one(d),
                    },
                    _ => one(d),
                }
            })?;
        let live = &live;
        let (b, zmap) = blast::comb_encoded(
            &sub,
            enc,
            *rules,
            aig,
            &values,
            &input_z,
            Some(&external),
            shared
                .as_deref_mut()
                .filter(|_| one_step)
                .and_then(|s| s.fills.as_mut()),
            keep.as_deref(),
        )
        .map_err(|e| {
            let at = match &e {
                Refusal::ZOperand { node, .. }
                | Refusal::LabelXz { node, .. }
                | Refusal::SelectTooWide { node, .. }
                | Refusal::PlainDriver { node, .. } => live.get(*node).copied(),
                Refusal::Internal { .. } => None,
            };
            let d = match &e {
                Refusal::Internal { stage: "comb", .. } => loop_diag(flat, &sub, live, &values, &e),
                _ => refusal_diag(&e),
            };
            one(match at {
                Some(i) => d.with_message(refusal_text(flat, i, &e)),
                None => d,
            })
        })?;
        values = b.sigs;
        drives = b.drives;
        if enc == Encoding::Two && !m.has_z_constant_source() {
            pads = pad_inputs(flat, &values, &drives, &zmap, aig);
        }
        let bad = z_on_inputs(flat, &nets.made, &zmap, &pads);
        if !bad.is_empty() {
            return Err(bad);
        }
    }

    let made_values = nets.made.iter().map(|m| bit0(&values, m.sig));
    let made_values: Vec<XLit> = made_values.collect::<Result<_, _>>()?;

    // Clock enables of the nets.
    let mut net_en: HashMap<SigId, XLit> = HashMap::new();
    {
        let mut g = G::new(aig);
        let t = XLit::defined(Lit::TRUE);
        for &(n, src) in &gates.order {
            let en = match src {
                NetSrc::Root => t,
                NetSrc::Latch { src, latch, .. } => {
                    let d = bit0(&values, fm.latches[latch].d)?;
                    g.and_x(net_en[&src], d)
                }
                NetSrc::Gate { src, gate } => {
                    let cg = &fm.clock_gates[gate];
                    let (e, te) = (bit0(&values, cg.en)?, bit0(&values, cg.te)?);
                    let either = g.or_x(e, te);
                    g.and_x(net_en[&src], either)
                }
                NetSrc::Bare { src, other } => {
                    let d = bit0(&values, other)?;
                    g.and_x(net_en[&src], d)
                }
            };
            // The gate of such a clock is on the closing edge of another one, and `en` has the enable of its opening edge.
            let en = match gates.late.get(&n) {
                Some(s) => bit0(&values, *s)?,
                None => en,
            };
            net_en.insert(n, en);
        }
    }
    let enable_of = |s: SigId, b: u32| gates.nets.get(&(s, b)).map(|n| net_en[&n.base]);

    // Next states.
    let mut nexts: Vec<(LatchId, Lit)> = Vec::new();
    let mut undefined: Vec<Vec<Lit>> = Vec::with_capacity(fm.regs.len());
    let mut resets: Vec<Lit> = Vec::with_capacity(fm.regs.len());
    // In the graph of one step the logic of a step with the edge of the one clock stays apart from what
    // happens without it ([`RegBit::rest`]).
    let apart = is_apart(nets, shared.as_deref());
    let on_made = nets.on_made();
    let mut rests: Vec<Vec<Option<RestBit>>> = Vec::with_capacity(fm.regs.len());
    for (ri, r) in fm.regs.iter().enumerate() {
        let st = &states[ri];
        let d = values
            .get(&r.d)
            .ok_or_else(|| {
                one(Diagnostic::new(
                    EQV0320,
                    format!("{} reads a signal without a value", flat.reg_label(ri)),
                ))
            })?
            .clone();
        let en = r.en.map(|s| bit0(&values, s)).transpose()?;
        let srst = match &r.sync_rst {
            Some((s, v)) => Some((bit0(&values, *s)?, const_bits(v, enc, rules, aig)?)),
            None => None,
        };
        let arst = match (&r.async_rst, flat.reg_mux[ri]) {
            (Some((s, l, _)), Some((_, rv))) => Some((
                active(bit0(&values, *s)?, *l),
                values.get(&rv).cloned().ok_or_else(|| {
                    one(Diagnostic::new(
                        EQV0320,
                        format!("{} has no reset value", flat.reg_label(ri)),
                    ))
                })?,
            )),
            _ => None,
        };
        let edge_en = enable_of(r.clk, 0).ok_or_else(|| {
            let text = format!("{} is on no clock of the run", flat.reg_label(ri));
            one(Diagnostic::new(EQV0320, text))
        })?;
        let edge_en = match gates.late_regs.get(&ri) {
            Some(s) => bit0(&values, *s)?,
            None => edge_en,
        };
        let mut g = G::new(aig);
        let mut next = d;
        if let Some(en) = en {
            next = mux_x(&mut g, rules, en, &next, &st.stored);
        }
        if let Some((s, v)) = &srst {
            next = mux_x(&mut g, rules, *s, v, &next);
        }
        if edge_en != XLit::defined(Lit::TRUE) {
            next = mux_x(&mut g, rules, edge_en, &next, &st.stored);
        }
        // A step without an edge of the clock keeps the stored value. The asynchronous reset below
        // needs no edge.
        if ticks[ri] != Lit::TRUE {
            let tick = XLit::defined(ticks[ri]);
            next = mux_x(&mut g, rules, tick, &next, &st.stored);
        }
        let mut reset = None;
        if let Some((sel, v)) = &arst {
            let sel = async_ctl(&mut g, rules, *sel);
            next = mux_x(&mut g, rules, sel, v, &next);
            reset = Some((sel, v));
        }
        resets.push(reset.map_or(Lit::FALSE, |(sel, _)| g.or(sel.v, sel.x)));
        let rest = next.iter().enumerate().map(|(k, edge)| {
            apart.then(|| RestBit {
                edge: *edge,
                arst: reset.map(|(sel, v)| (sel, v[k])),
                stored: st.stored[k],
                on_made: on_made[ri],
            })
        });
        rests.push(rest.collect());
        undefined.push(if one_step {
            next.iter().map(|b| b.x).collect()
        } else {
            vec![Lit::FALSE; next.len()]
        });
        for (k, (v, x)) in st.ids.iter().enumerate() {
            nexts.push((*v, next[k].v));
            if let Some(x) = x {
                nexts.push((*x, next[k].x));
            }
        }
    }
    for (id, lit) in nexts {
        aig.set_next(id, lit);
    }

    let mut sigs = BTreeMap::new();
    let mut top_drives = BTreeMap::new();
    let ports: HashSet<SigId> = { m.modules[m.top.index()].ports.iter() }
        .map(|p| p.sig)
        .collect();
    for (i, f) in flat.top_map.iter().enumerate() {
        let id = SigId(u32::try_from(i).unwrap_or(u32::MAX));
        if is_small && !ports.contains(&id) {
            continue;
        }
        if let Some(b) = values.get(f) {
            sigs.insert(id, b.clone());
        }
        if let Some(d) = drives.get(f) {
            top_drives.insert(id, d.clone());
        }
    }
    if shared.is_none() {
        return Ok(Encoded {
            sigs,
            drives: top_drives,
            ports: BTreeMap::new(),
            cells: Vec::new(),
            port_edges: BTreeMap::new(),
            regs: Vec::new(),
            all: Vec::new(),
            made: Vec::new(),
        });
    }
    // A bit of an output port that is a clock has the enable of the clock as its value: that is what is left to
    // compare, because both designs have the same wave there but for it (`crate::miter`).
    let shown = |en: XLit| {
        if drops_enable(rules) {
            XLit::defined(Lit::TRUE)
        } else {
            en
        }
    };
    let clocks = nets.port_clocks();
    let mut port_edges = BTreeMap::new();
    for p in m.modules[m.top.index()]
        .ports
        .iter()
        .filter(|p| p.dir == Dir::Out)
    {
        let (name, s) = (p.name.key(), flat.top_map[p.sig.index()]);
        let own: Vec<_> = clocks.range((name.clone(), 0)..=(name, u32::MAX)).collect();
        if own.is_empty() {
            continue;
        }
        let w = flat.width(s) as usize;
        let none = vec![XLit::defined(Lit::FALSE); w];
        // Without a value of its own every bit of the port has to be a clock.
        let bits = sigs.get(&p.sig).cloned();
        let mut bits = bits.or((own.len() == w).then_some(none)).ok_or_else(|| {
            let text = format!("the output port `{}` has bits without a value", p.name);
            one(Diagnostic::new(EQV0320, text))
        })?;
        for ((_, b), wave) in own {
            if let (Some(bit), Some(en)) = (bits.get_mut(*b as usize), enable_of(s, *b)) {
                *bit = shown(en);
            }
            if let Some(e) = nets.opens(wave) {
                port_edges.insert((p.sig, *b), e);
            }
        }
        sigs.insert(p.sig, bits);
    }
    let waves = nets.cell_clocks();
    let mut cells = Vec::new();
    for (path, inst, pin, sig) in &flat.cell_clock {
        let key = (flat.inst_key(*path, inst), pin.clone());
        let Some(en) = enable_of(*sig, 0).filter(|_| nets.gated_pins.contains(&key)) else {
            continue;
        };
        let wave = waves.get(&key);
        let opens = wave.filter(|w| w.made).and_then(Wave::event);
        let opens = opens.map(|e| (e.port, e.edge == Edge::Neg));
        let made = shared.as_ref().map(|s| &s.made);
        cells.push(CellPin {
            edge: wave.and_then(|w| nets.opens(w)),
            made_edge: opens.and_then(|e| made?.get(&e).copied()),
            is_made: false,
            key: key.0,
            inst: format!("{}{}", flat.paths[*path as usize], inst.as_flat()),
            port: pin.clone(),
            dir: Dir::In,
            bits: vec![shown(en)],
        });
    }
    for (list, dir) in [(&flat.cell_in, Dir::In), (&flat.cell_out, Dir::Out)] {
        for (path, inst_name, port, sig) in list {
            let inst = format!("{}{}", flat.paths[*path as usize], inst_name.as_flat());
            let Some(bits) = pads.get(sig).or_else(|| values.get(sig)).cloned() else {
                return Err(one(Diagnostic::new(
                    EQV0320,
                    format!("the pin `{port}` of the cell instance `{inst}` has no value"),
                )));
            };
            cells.push(CellPin {
                key: flat.inst_key(*path, inst_name),
                inst,
                port: port.clone(),
                dir,
                bits,
                edge: None,
                made_edge: None,
                is_made: false,
            });
        }
    }
    let nets = flop_net_names(m, flat);
    let regs = fm
        .regs
        .iter()
        .enumerate()
        .map(|(ri, r)| {
            let prefix = flat.dotted(flat.reg_org[ri].path);
            let named = r.name.width() == Some(u64::from(flat.width(r.q)));
            let (declared, vector) = if named {
                (r.name.bit_names().unwrap_or_default(), r.name.flat_names())
            } else {
                (Vec::new(), Vec::new())
            };
            states[ri]
                .ids
                .iter()
                .enumerate()
                .map(|(k, (v, x))| {
                    let rest = rests[ri][k];
                    if let Some((n, inverted)) = &nets[ri] {
                        return RegBit {
                            name: Some(n.clone()),
                            flat: None,
                            inverted: *inverted,
                            value: *v,
                            x: *x,
                            undefined: undefined[ri][k],
                            reset: resets[ri],
                            rest,
                        };
                    }
                    RegBit {
                        name: declared.get(k).map(|b| format!("{prefix}{b}")),
                        flat: vector
                            .get(k)
                            .and_then(Option::as_ref)
                            .map(|b| format!("{prefix}{b}")),
                        inverted: false,
                        value: *v,
                        x: *x,
                        undefined: undefined[ri][k],
                        reset: resets[ri],
                        rest,
                    }
                })
                .collect()
        })
        .collect();
    let all = (0..if is_small { 0 } else { fm.sigs.len() })
        .filter_map(|s| values.get(&SigId(u32::try_from(s).unwrap_or(u32::MAX))))
        .flatten()
        .copied()
        .collect();
    let mut ports = BTreeMap::new();
    if shared.as_ref().is_some_and(|s| s.fills.is_some()) {
        let of = |(name, sig): (String, SigId)| Some((name, values.get(&sig)?.clone()));
        ports.extend(flat.inner_ports(m).into_iter().filter_map(of));
    }
    Ok(Encoded {
        sigs,
        drives: top_drives,
        cells,
        port_edges,
        ports,
        regs,
        all,
        made: { made_values.into_iter() }.collect(),
    })
}

/// The names of library flops. A register of a module that holds nothing else (one register,
/// no instance, no latch) is a flop cell: its own name is the state variable of the library
/// (`IQ`), which says nothing about the design. When the flop instance has the name that
/// synthesis gives a register bit, `<register>_reg` with its indices ([`reg_instance_name`]),
/// that instance path is the name, not inverted: it names the stored value, and a netlist may
/// name the output net after the port it drives instead. Otherwise the name of the register
/// bit is the declared name of the net bit that its output reaches through plain copies
/// and inverters (at most three steps), and whether that route inverts. The nearest name wins; a register that reaches no named net, or two different names at the
/// same distance, has no entry. One sort of the named net bits and at
/// most three passes over the nodes, each looking up only the signals reached so far.
fn flop_net_names(m: &Model, flat: &Flat) -> Vec<Option<(String, bool)>> {
    let fm = &flat.module;
    let mut out: Vec<Option<(String, bool)>> = vec![None; fm.regs.len()];
    let mut frontier: HashMap<SigId, Vec<(usize, bool)>> = HashMap::new();
    for (i, r) in fm.regs.iter().enumerate() {
        let path = flat.reg_org[i].path;
        let module = &m.modules[flat.path_mod[path as usize].index()];
        if path == 0
            || flat.reg_org[i].index == clock_gate::levels::HELD
            || module.regs.len() != 1
            || !module.insts.is_empty()
            || !module.latches.is_empty()
            || flat.width(r.q) != 1
        {
            continue;
        }
        if let Some(name) = reg_instance_name(&flat.path_keys[path as usize]) {
            out[i] = Some((name, false));
            continue;
        }
        let sig = flat.reg_mux[i].map_or(r.q, |(n, _)| fm.nodes[n].out);
        frontier.entry(sig).or_default().push((i, false));
    }
    if frontier.is_empty() {
        return out;
    }
    let mut bits: Vec<(SigId, u32, NameSrc)> = flat.net_bits.clone();
    bits.sort_by_key(|b| b.0);
    let mut found: Vec<Vec<(u8, String, bool)>> = vec![Vec::new(); fm.regs.len()];
    for round in 0..4u8 {
        for (sig, regs) in &frontier {
            let lo = bits.partition_point(|b| b.0 < *sig);
            for &(_, path, src) in bits[lo..].iter().take_while(|b| b.0 == *sig) {
                let module = &m.modules[flat.path_mod[path as usize].index()];
                let (rank, name, offset) = match src {
                    NameSrc::Sig(s) => (round * 2, module.sigs[s as usize].name.as_ref(), 0),
                    NameSrc::Concat { node, arg } => {
                        let n = &module.nodes[node as usize];
                        let below: u32 = n.args[arg as usize + 1..]
                            .iter()
                            .map(|a| module.sigs[a.index()].width)
                            .sum();
                        (
                            round * 2 + 1,
                            module.sigs[n.out.index()].name.as_ref(),
                            below,
                        )
                    }
                };
                let Some(bit) = name.and_then(|n| n.try_bit(u64::from(offset))) else {
                    continue;
                };
                let text = format!("{}{bit}", flat.dotted(path));
                for &(r, inv) in regs {
                    found[r].push((rank, text.clone(), inv));
                }
            }
        }
        if round == 3 {
            break;
        }
        let mut next: HashMap<SigId, Vec<(usize, bool)>> = HashMap::new();
        for n in &fm.nodes {
            let flip = match n.op {
                Op::Concat | Op::Slice { lo: 0, width: 1 } => false,
                Op::Not => true,
                _ => continue,
            };
            if n.args.len() != 1 || flat.width(n.out) != 1 {
                continue;
            }
            if let Some(list) = frontier.get(&n.args[0]) {
                let e = next.entry(n.out).or_default();
                e.extend(list.iter().map(|&(r, inv)| (r, inv ^ flip)));
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    // The nearest name wins: the net bit that the output connects to beats the nets that copy
    // it further out (a port of the instance, a bus); the signal itself beats a bus that is
    // built from it. Names of the same distance must agree.
    for (i, f) in found.into_iter().enumerate() {
        if out[i].is_some() {
            continue;
        }
        let Some(best) = f.iter().map(|x| x.0).min() else {
            continue;
        };
        let mut it = f.into_iter().filter(|x| x.0 == best);
        if let Some((_, first, inv)) = it.next()
            && it.all(|(_, n, v)| n == first && v == inv)
        {
            out[i] = Some((first, inv));
        }
    }
    out
}

/// The instance path `path` with dots, when its last name has the form `<register>_reg`
/// followed by indices only (`rdata_q_reg[0]`, `m_reg[2][7]`, an escaped `\x_reg`, see
/// `craft_core::reg_name::is_flop_path`, which reads the scopes of generate blocks before it:
/// `g_rf_flops[10].rf_reg_q_reg[0]`); `None` for any other name.
fn reg_instance_name(path: &HierPath) -> Option<String> {
    let last = path.segments().last()?;
    craft_core::reg_name::is_flop_path(last).then(|| path.display())
}

fn bit0(values: &BTreeMap<SigId, Vec<XLit>>, s: SigId) -> Result<XLit, Vec<Diagnostic>> {
    values
        .get(&s)
        .and_then(|b| b.first().copied())
        .ok_or_else(|| {
            one(Diagnostic::new(
                EQV0320,
                format!("signal {} has no value", s.0),
            ))
        })
}

fn const_bits(
    c: &Bits4,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
) -> Result<Vec<XLit>, Vec<Diagnostic>> {
    logic::blast(&Op::Const(c.clone()), &[], c.width(), enc, rules, aig)
        .map_err(|e| one(refusal_diag(&e)))
}

/// The signals a node reads: its operands, and the enable and data of a three-state driver.
fn node_reads(n: &Node) -> Vec<SigId> {
    let mut r = n.args.clone();
    if let Op::Tristate { en, d } = n.op {
        r.push(en);
        r.push(d);
    }
    r
}

/// The nodes of `m` that a topological pass at word level cannot order (in a cycle or behind
/// one). The signals of `known` and the signals no node drives are ready.
fn word_stuck(m: &Module, known: &BTreeMap<SigId, Vec<XLit>>) -> Vec<usize> {
    let mut def: HashMap<SigId, usize> = HashMap::new();
    for (i, n) in m.nodes.iter().enumerate() {
        def.insert(n.out, i);
    }
    let mut waiting = vec![0usize; m.nodes.len()];
    let mut users: Vec<Vec<usize>> = vec![Vec::new(); m.nodes.len()];
    let mut queue = Vec::new();
    for (i, n) in m.nodes.iter().enumerate() {
        for s in node_reads(n) {
            if known.contains_key(&s) {
                continue;
            }
            if let Some(&j) = def.get(&s) {
                waiting[i] += 1;
                users[j].push(i);
            }
        }
        if waiting[i] == 0 {
            queue.push(i);
        }
    }
    let mut done = vec![false; m.nodes.len()];
    while let Some(i) = queue.pop() {
        done[i] = true;
        for &u in &users[i] {
            waiting[u] -= 1;
            if waiting[u] == 0 {
                queue.push(u);
            }
        }
    }
    (0..m.nodes.len()).filter(|i| !done[*i]).collect()
}

/// Bits of signals that no wiring node drives, as runs `(sig, lo, width)`, least significant
/// first.
#[derive(Default)]
struct Runs(Vec<(SigId, u32, u32)>);

impl Runs {
    fn push(&mut self, sig: SigId, bit: u32) {
        if let Some(r) = self.0.last_mut()
            && r.0 == sig
            && r.1 + r.2 == bit
        {
            r.2 += 1;
            return;
        }
        self.0.push((sig, bit, 1));
    }
}

/// The bit that wiring or an inverter hands on to bit `b` of the output of node `i`, inverted or not.
/// `None` for another node and for a bit that comes from no operand.
pub(crate) fn wire_source(m: &Module, i: usize, b: u32) -> Option<(SigId, u32)> {
    let n = &m.nodes[i];
    let width = |s: &SigId| m.sigs[s.index()].width;
    let first = *n.args.first()?;
    match n.op {
        Op::Slice { lo, .. } => Some((first, lo + b)),
        Op::Not => Some((first, b)),
        Op::LogNot | Op::RedOr => (width(&first) == 1).then_some((first, 0)),
        Op::Repl(_) => Some((first, b % width(&first).max(1))),
        Op::Ext { signed, .. } => {
            let last = width(&first).checked_sub(1)?;
            (b <= last || signed).then_some((first, b.min(last)))
        }
        Op::Concat => {
            let mut at = b;
            for a in n.args.iter().rev() {
                if at < width(a) {
                    return Some((*a, at));
                }
                at -= width(a);
            }
            None
        }
        _ => None,
    }
}

/// The source of each bit of a signal that wiring (`Concat`, `Slice`) drives: the bit of a
/// signal that no wiring node drives. Resolved one bit at a time and remembered, so each bit
/// is followed once; a bit that wiring makes from itself has none.
struct BitSources<'m> {
    m: &'m Module,
    def: HashMap<SigId, usize>,
    /// The offset of each operand of a `Concat` node, least significant first.
    offsets: HashMap<usize, Vec<u32>>,
    /// `None` while the bit is on the walk and for a bit that wiring makes from itself.
    memo: HashMap<(SigId, u32), Option<(SigId, u32)>>,
}

impl BitSources<'_> {
    fn wiring(&self, s: SigId) -> Option<usize> {
        self.def
            .get(&s)
            .copied()
            .filter(|i| matches!(self.m.nodes[*i].op, Op::Concat | Op::Slice { .. }))
    }

    /// The bit that wiring node `i` copies to bit `b` of its output.
    fn step(&mut self, i: usize, b: u32) -> Option<(SigId, u32)> {
        let n = &self.m.nodes[i];
        if !matches!(n.op, Op::Concat) {
            return wire_source(self.m, i, b);
        }
        let m = self.m;
        let off = self.offsets.entry(i).or_insert_with(|| {
            let mut at = 0;
            n.args
                .iter()
                .rev()
                .map(|a| {
                    let o = at;
                    at += m.sigs[a.index()].width;
                    o
                })
                .collect()
        });
        let k = off.partition_point(|o| *o <= b).checked_sub(1)?;
        let arg = n.args[n.args.len() - 1 - k];
        let bit = b - off[k];
        (bit < m.sigs[arg.index()].width).then_some((arg, bit))
    }

    fn source(&mut self, s: SigId, b: u32) -> Option<(SigId, u32)> {
        let mut path: Vec<(SigId, u32)> = Vec::new();
        let mut at = (s, b);
        let found = loop {
            let Some(i) = self.wiring(at.0) else {
                break Some(at);
            };
            if let Some(r) = self.memo.get(&at) {
                break *r;
            }
            self.memo.insert(at, None);
            path.push(at);
            match self.step(i, at.1) {
                Some(next) => at = next,
                None => break None,
            }
        };
        for p in path {
            self.memo.insert(p, found);
        }
        found
    }
}

/// The signals that may carry a z: the `input_z` signals, three-state drivers and constants
/// with a z bit, followed through the ops that pass bits through unchanged (the same ops as
/// `blast::comb` follows). An over-approximation by signal, not by bit.
fn may_be_z(m: &Module, input_z: &BTreeMap<SigId, Vec<bool>>) -> HashSet<SigId> {
    let mut z: HashSet<SigId> = input_z.keys().copied().collect();
    let mut readers: HashMap<SigId, Vec<usize>> = HashMap::new();
    let mut sources: Vec<SigId> = Vec::new();
    for (i, n) in m.nodes.iter().enumerate() {
        for a in &n.args {
            readers.entry(*a).or_default().push(i);
        }
        let source = match &n.op {
            Op::Tristate { .. } => true,
            Op::Const(b) => b.bits().contains(&Bit4::Z),
            _ => false,
        };
        if source && z.insert(n.out) {
            sources.push(n.out);
        }
    }
    sources.extend(input_z.keys().copied());
    let mut work: Vec<usize> = Vec::new();
    for s in &sources {
        work.extend(readers.get(s).into_iter().flatten().copied());
    }
    while let Some(i) = work.pop() {
        let n = &m.nodes[i];
        let data: Vec<SigId> = match &n.op {
            Op::Concat | Op::Repl(_) | Op::Slice { .. } | Op::Ext { .. } => n.args.clone(),
            Op::Mux { .. } => n.args.iter().skip(1).copied().collect(),
            Op::Select { .. } => n
                .args
                .iter()
                .enumerate()
                .filter(|(k, _)| k % 2 == 0 && *k > 0 || *k == n.args.len() - 1)
                .map(|(_, a)| *a)
                .collect(),
            Op::DynSlice { .. } => n.args.iter().take(1).copied().collect(),
            _ => continue,
        };
        if data.iter().any(|a| z.contains(a)) && z.insert(n.out) {
            work.extend(readers.get(&n.out).into_iter().flatten().copied());
        }
    }
    z
}

/// Replaces a node of `stuck` that is an `And` with an all-zero constant operand, or an `Or`
/// with an all-one one, of the width of its result, by that constant: the result is the
/// constant whatever the other operands are (x included), so the node reads nothing. A
/// parameter that gates a path (`FALL_THROUGH & push`) closes a cycle of words through the
/// other operand and no cycle of bits. A node whose other operand may be z is refused with
/// `Refusal::ZOperand` like an `And` of a z anywhere else. Returns whether a node changed.
fn decide_by_constants(
    sub: &mut Module,
    stuck: &[usize],
    input_z: &BTreeMap<SigId, Vec<bool>>,
) -> Result<bool, Refusal> {
    let consts: HashMap<SigId, Bits4> = sub
        .nodes
        .iter()
        .filter_map(|n| match &n.op {
            Op::Const(b) if b.is_two_valued() => Some((n.out, b.clone())),
            _ => None,
        })
        .collect();
    let mut zs: Option<HashSet<SigId>> = None;
    let mut changed = false;
    for &k in stuck {
        let control = match sub.nodes[k].op {
            Op::And => Bit4::Zero,
            Op::Or => Bit4::One,
            _ => continue,
        };
        let w = sub.sigs[sub.nodes[k].out.index()].width;
        let decided = sub.nodes[k].args.iter().any(|a| {
            consts
                .get(a)
                .is_some_and(|b| b.width() == w && b.bits().iter().all(|x| *x == control))
        });
        if !decided {
            continue;
        }
        let zs = zs.get_or_insert_with(|| may_be_z(sub, input_z));
        let n = &sub.nodes[k];
        if let Some(operand) = n.args.iter().position(|a| zs.contains(a)) {
            return Err(Refusal::ZOperand {
                node: k,
                op: if control == Bit4::Zero { "And" } else { "Or" }.to_owned(),
                operand,
                bit: 0,
            });
        }
        let n = &mut sub.nodes[k];
        n.op = Op::Const(Bits4::repeat(control, w));
        n.args.clear();
        changed = true;
    }
    Ok(changed)
}

/// The signals that something other than the live nodes of the flat module reads after the
/// blast: the registers, latches, clock gates, instances and ports, the nodes that the clock
/// recognition took out of the live list, and the tables of `flat` (outputs, cell pins, reset
/// values). A signal in a fused sum tree gets no value, so none of these may be inside one, and the
/// bits that nothing here reads have none that means something (`blast::fuse`). The named nets of
/// `flat` are not here: they give names to registers by their signals, and nobody reads their
/// values. A `logic unused = sum[34]` of the source is one.
fn external_reads(flat: &Flat, fm: &crate::ir::Module, live: &[usize]) -> Vec<SigId> {
    let mut out: Vec<SigId> = Vec::new();
    let in_live: HashSet<usize> = live.iter().copied().collect();
    for (i, n) in fm.nodes.iter().enumerate() {
        if !in_live.contains(&i) {
            out.extend(n.args.iter().copied());
            if let crate::ir::Op::Tristate { en, d } = n.op {
                out.extend([en, d]);
            }
        }
    }
    for r in &fm.regs {
        out.extend([r.clk, r.d]);
        out.extend(r.en);
        out.extend(r.sync_rst.as_ref().map(|x| x.0));
        if let Some((a, _, v)) = &r.async_rst {
            out.extend([*a, *v]);
        }
    }
    for l in &fm.latches {
        out.extend([l.en, l.d]);
    }
    for g in &fm.clock_gates {
        out.extend([g.clk, g.en, g.te]);
    }
    for i in &fm.insts {
        out.extend(i.conns.iter().map(|c| c.sig));
    }
    out.extend(fm.ports.iter().map(|p| p.sig));
    out.extend(flat.inputs.iter().map(|x| x.1));
    out.extend(flat.outputs.iter().map(|x| x.1));
    out.extend(flat.cell_in.iter().map(|x| x.3));
    out.extend(flat.cell_clock.iter().map(|x| x.3));
    out.extend(flat.reg_mux.iter().flatten().map(|x| x.1));
    out.sort_unstable();
    out.dedup();
    out
}

/// Makes the dependencies of the slices on a word-level cycle exact. A cell that reads one bit
/// of a bus and drives another bit of it is a cycle of words (the bus, the slice, the cell, the
/// concatenation that builds the bus) but not of bits; the verifier accepts it, as it checks
/// such cycles at bit level. Every `Slice` that the word-level pass cannot order and that reads
/// a wiring node is rewritten to read the source bits of its range directly: one `Slice`, or a
/// `Concat` of new `Slice` nodes (appended, with the flat node of the slice in `origin`). The
/// values are the same bits, so the encoding does not change; a cycle that remains is a loop
/// of bits or passes an operator other than wiring, and the blaster refuses it. A slice with a
/// bit that wiring makes from itself is left as it is.
///
/// Drives: a rewritten slice whose source bits have no three-state driver has no drive entry,
/// where the chain through a `Concat` with a three-state operand gave it an all-ones one. Both
/// mean driven; only an `Op::Resolve` reading the slice tells them apart, and it then refuses
/// (`EQV0333`) what it accepted, so the rewrite can only refuse more.
///
/// Cost: one topological pass; when it leaves nodes, each bit of a wiring signal that a stuck
/// slice reaches is followed once (a binary search in a `Concat`), and a slice costs its width.
fn fold_wiring(
    sub: &mut Module,
    origin: &mut Vec<usize>,
    known: &BTreeMap<SigId, Vec<XLit>>,
    input_z: &BTreeMap<SigId, Vec<bool>>,
) -> Result<(), Refusal> {
    let mut stuck = word_stuck(sub, known);
    if stuck.is_empty() {
        return Ok(());
    }
    if decide_by_constants(sub, &stuck, input_z)? {
        stuck = word_stuck(sub, known);
        if stuck.is_empty() {
            return Ok(());
        }
    }
    let mut src = BitSources {
        m: sub,
        def: sub
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.out, i))
            .collect(),
        offsets: HashMap::new(),
        memo: HashMap::new(),
    };
    let mut rewrite: Vec<(usize, Runs)> = Vec::new();
    'slices: for &k in &stuck {
        let Op::Slice { lo, width } = sub.nodes[k].op else {
            continue;
        };
        let a = sub.nodes[k].args[0];
        if src.wiring(a).is_none() {
            continue;
        }
        let mut r = Runs::default();
        for b in lo..lo + width {
            let Some((s, sb)) = src.source(a, b) else {
                continue 'slices;
            };
            r.push(s, sb);
        }
        rewrite.push((k, r));
    }
    for (k, r) in rewrite {
        if let [(s, lo, w)] = r.0[..] {
            let n = &mut sub.nodes[k];
            n.args = vec![s];
            n.op = if lo == 0 && sub.sigs[s.index()].width == w {
                Op::Concat
            } else {
                Op::Slice { lo, width: w }
            };
            continue;
        }
        let mut args = Vec::with_capacity(r.0.len());
        for &(s, lo, w) in r.0.iter().rev() {
            if lo == 0 && sub.sigs[s.index()].width == w {
                args.push(s);
                continue;
            }
            let out = SigId(u32::try_from(sub.sigs.len()).map_err(|_| {
                Refusal::internal("fold", "the flat design has more signals than an id holds")
            })?);
            sub.sigs.push(crate::ir::Sig {
                width: w,
                name: None,
            });
            sub.nodes.push(Node {
                op: Op::Slice { lo, width: w },
                args: vec![s],
                out,
            });
            origin.push(origin[k]);
            args.push(out);
        }
        let n = &mut sub.nodes[k];
        n.op = Op::Concat;
        n.args = args;
    }
    Ok(())
}

#[cfg(feature = "mutation-controls")]
fn folds_any_arms(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::FoldsAnyArms)
}

#[cfg(not(feature = "mutation-controls"))]
fn folds_any_arms(_rules: &Rules) -> bool {
    false
}

#[cfg(feature = "mutation-controls")]
fn fold_ignores_label_x(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::FoldIgnoresLabelX)
}

#[cfg(not(feature = "mutation-controls"))]
fn fold_ignores_label_x(_rules: &Rules) -> bool {
    false
}

/// Rewrites nodes whose result is known from the text of the design, without a change of a bit:
///
/// - A conditional or a select whose arms are all one signal becomes a copy of it. IEEE 1800-2023
///   11.4.11 merges the arms bit by bit under an x condition, and a bit merged with itself is itself, x
///   included. A variable that a `case` gives its default again in an arm is one, and the sum below it
///   is inside the tree of the sum above only without it (`blast::fuse`). The arms are compared
///   through copies (a one-operand concatenation, a whole slice). A signal that may be z is left
///   alone: under an x condition two z make an x. An x that a conditional or select gives a label is
///   an unknown 0 or 1, and one that is wired to the label is refused (`EQV0311`), so a choice that
///   reaches a label stays a choice when its arms have a constant x.
/// - Wiring that reads constants only, some of them with an x, becomes a constant. `{58{1'bx}}` says
///   nothing about any of its bits. As a replication of one constant they would be one unknown bit
///   (`blast::fill`), and gold could not take the value of the netlist in each of them.
///
/// Cost: one pass over the nodes, in topological order.
fn fold_known(sub: &mut Module, input_z: &BTreeMap<SigId, Vec<bool>>, rules: &Rules) {
    let any_arms = folds_any_arms(rules);
    let zs = may_be_z(sub, input_z);
    let def: HashMap<SigId, usize> = sub.nodes.iter().map(|n| n.out).zip(0..).collect();
    let mut waits = vec![0u32; sub.nodes.len()];
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); sub.nodes.len()];
    for (i, n) in sub.nodes.iter().enumerate() {
        for j in n.args.iter().filter_map(|a| def.get(a)) {
            readers[*j].push(i);
            waits[i] += 1;
        }
    }
    let mut ready: Vec<usize> = (0..waits.len()).filter(|i| waits[*i] == 0).collect();
    let labels = if fold_ignores_label_x(rules) {
        vec![false; sub.nodes.len()]
    } else {
        reaches_label(sub, &def)
    };
    // What each signal is a copy of.
    let mut of: HashMap<SigId, SigId> = HashMap::new();
    while let Some(i) = ready.pop() {
        for &u in &readers[i] {
            waits[u] -= 1;
            if waits[u] == 0 {
                ready.push(u);
            }
        }
        if let Some(c) = wired_constant(sub, &def, i) {
            let n = &mut sub.nodes[i];
            n.op = Op::Const(c);
            n.args.clear();
            continue;
        }
        let n = &sub.nodes[i];
        let w = sub.sigs[n.out.index()].width;
        let is_choice = matches!(n.op, Op::Mux { .. } | Op::Select { .. });
        let copied: Option<Vec<SigId>> = match n.op {
            Op::Concat | Op::Repl(1) | Op::Slice { lo: 0, .. } if n.args.len() == 1 => {
                Some(n.args.clone())
            }
            Op::Mux { .. } => Some(n.args[1..].to_vec()),
            Op::Select { .. } => {
                let values = n.args.iter().skip(2).step_by(2);
                Some(values.chain(n.args.last()).copied().collect())
            }
            _ => None,
        };
        let source = |s: &SigId| of.get(s).copied().unwrap_or(*s);
        let Some(first) = copied.as_ref().and_then(|c| c.first()).map(source) else {
            continue;
        };
        let one = any_arms || copied.iter().flatten().all(|s| source(s) == first);
        if !one || zs.contains(&first) || sub.sigs[first.index()].width != w {
            continue;
        }
        // What decides the choice goes with it. The check of the x rules has to see a z in it, and an x
        // or z in a label.
        let refused = |s: &SigId| zs.contains(s) || has_constant_x(sub, &def, *s);
        let decides = |k: usize| match n.op {
            Op::Mux { .. } => k == 0,
            _ => k == 0 || (k % 2 == 1 && k + 1 < n.args.len()),
        };
        let mut read = n.args.iter().enumerate().filter(|(k, _)| decides(*k));
        if is_choice && read.any(|(_, s)| refused(s)) {
            continue;
        }
        if is_choice && labels[i] && has_constant_x(sub, &def, first) {
            continue;
        }
        of.insert(n.out, first);
        if is_choice {
            let n = &mut sub.nodes[i];
            n.op = Op::Concat;
            n.args = vec![first];
        }
    }
}

/// The nodes whose bits reach a label of a select through wiring and the values of conditionals and
/// selects.
fn reaches_label(m: &Module, def: &HashMap<SigId, usize>) -> Vec<bool> {
    let mut seen = vec![false; m.nodes.len()];
    let mut work: Vec<SigId> = Vec::new();
    for n in &m.nodes {
        if let Op::Select { .. } = n.op {
            // The selector, a label and a value for each item, the default.
            let items = n.args.len().saturating_sub(1);
            work.extend((1..items).step_by(2).map(|k| n.args[k]));
        }
    }
    while let Some(s) = work.pop() {
        let Some(&i) = def.get(&s) else { continue };
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let n = &m.nodes[i];
        match n.op {
            Op::Concat | Op::Repl(_) | Op::Slice { .. } | Op::Ext { .. } => work.extend(&n.args),
            Op::Mux { .. } => work.extend(n.args.iter().skip(1)),
            Op::Select { .. } => {
                work.extend(n.args.iter().skip(2).step_by(2).chain(n.args.last()));
            }
            _ => {}
        }
    }
    seen
}

/// Whether the wiring behind `s` reads a constant with an x or z bit, whatever bits it takes of it.
fn has_constant_x(m: &Module, def: &HashMap<SigId, usize>, s: SigId) -> bool {
    let mut seen = HashSet::new();
    let mut work = vec![s];
    while let Some(s) = work.pop() {
        let Some(&i) = def.get(&s).filter(|i| seen.insert(**i)) else {
            continue;
        };
        let n = &m.nodes[i];
        match &n.op {
            Op::Const(c) if !c.is_two_valued() => return true,
            Op::Concat | Op::Repl(_) | Op::Slice { .. } | Op::Ext { .. } => work.extend(&n.args),
            _ => {}
        }
    }
    false
}

/// The value of wiring node `i` when it reads constants only and has an x bit.
fn wired_constant(m: &Module, def: &HashMap<SigId, usize>, i: usize) -> Option<Bits4> {
    let n = &m.nodes[i];
    if !matches!(
        n.op,
        Op::Concat | Op::Repl(_) | Op::Slice { .. } | Op::Ext { .. }
    ) {
        return None;
    }
    let constant = |s: &SigId| match &m.nodes[*def.get(s)?].op {
        Op::Const(b) => Some(b.bits()),
        _ => None,
    };
    // The last operand of a concatenation has the lowest bits.
    let args: Vec<&[Bit4]> = n.args.iter().rev().map(constant).collect::<Option<_>>()?;
    let all = args.concat();
    if !all.contains(&Bit4::X) {
        return None;
    }
    let w = m.sigs[n.out.index()].width as usize;
    let bits: Vec<Bit4> = match n.op {
        Op::Repl(k) => all.repeat(k as usize),
        Op::Slice { lo, .. } => all.into_iter().skip(lo as usize).take(w).collect(),
        Op::Ext { signed, .. } => {
            let top = if signed { *all.last()? } else { Bit4::Zero };
            all.into_iter()
                .chain(std::iter::repeat(top))
                .take(w)
                .collect()
        }
        _ => all,
    };
    (bits.len() == w && bits.contains(&Bit4::X)).then(|| Bits4::new(bits))
}

/// Orders the cycles of words that remain after `fold_wiring` and are no cycles of bits (a
/// whole struct variable joined through a `Mux` or `Select`, partial writes merged at a
/// join). Each strongly connected component of the word graph is unrolled as
/// `verify::unroll_plan` says: copy `c` of its nodes (new nodes and signals) reads copy `c` of
/// the nodes before it and copy `c - 1` of the nodes from itself on, copy 0 being a zero
/// constant of the signal, and the last copy is the original node, so every reader of the
/// component keeps its signal. Every bit is right in the last copy because the bit graph is
/// acyclic. The nodes copied are the nodes of the components, the copies their longest
/// backward bit path plus one.
///
/// A bit loop, a bound passed or a component the plan does not know leaves the nodes as they
/// are, and the blaster refuses them (`EQV0320`, or `EQV0322` for a reset).
fn unroll_cycles(
    sub: &mut Module,
    origin: &mut Vec<usize>,
    known: &BTreeMap<SigId, Vec<XLit>>,
    rules: &Rules,
) -> Result<(), Refusal> {
    let stuck = word_stuck(sub, known);
    if stuck.is_empty() {
        return Ok(());
    }
    let Ok(plan) = crate::verify::unroll_plan(sub, &stuck, *rules) else {
        return Ok(());
    };
    let overflow =
        || Refusal::internal("fold", "the flat design has more signals than an id holds");
    for region in plan {
        let nodes = region.nodes;
        let passes = region.passes as usize;
        let outs: Vec<SigId> = nodes.iter().map(|i| sub.nodes[*i].out).collect();
        let at: HashMap<SigId, usize> = outs.iter().copied().zip(0..).collect();
        let fresh = |sub: &mut Module, width: u32| -> Result<SigId, Refusal> {
            let id = SigId(u32::try_from(sub.sigs.len()).map_err(|_| overflow())?);
            sub.sigs.push(crate::ir::Sig { width, name: None });
            Ok(id)
        };
        // copies[c - 1][pos]: the output of copy `c` for 1 <= c < passes.
        let mut copies: Vec<Vec<SigId>> = Vec::new();
        for _ in 1..passes {
            let mut row = Vec::with_capacity(outs.len());
            for o in &outs {
                row.push(fresh(sub, sub.sigs[o.index()].width)?);
            }
            copies.push(row);
        }
        let mut zeros: HashMap<usize, SigId> = HashMap::new();
        // The signal of `pos` in copy `c`: 0 is the placeholder, `passes` the original.
        let mut sig_of = |sub: &mut Module,
                          origin: &mut Vec<usize>,
                          c: usize,
                          pos: usize|
         -> Result<SigId, Refusal> {
            if c == passes {
                return Ok(outs[pos]);
            }
            if c > 0 {
                return Ok(copies[c - 1][pos]);
            }
            if let Some(z) = zeros.get(&pos) {
                return Ok(*z);
            }
            let w = sub.sigs[outs[pos].index()].width;
            let z = fresh(sub, w)?;
            sub.nodes.push(Node {
                op: Op::Const(Bits4::repeat(Bit4::Zero, w)),
                args: Vec::new(),
                out: z,
            });
            origin.push(origin[nodes[pos]]);
            zeros.insert(pos, z);
            Ok(z)
        };
        // The reads of a node of copy `c` at `pos`.
        let mut remap = |sub: &mut Module,
                         origin: &mut Vec<usize>,
                         s: SigId,
                         c: usize,
                         pos: usize|
         -> Result<SigId, Refusal> {
            match at.get(&s) {
                Some(&q) if q < pos => sig_of(sub, origin, c, q),
                Some(&q) => sig_of(sub, origin, c - 1, q),
                None => Ok(s),
            }
        };
        for c in 1..=passes {
            for (pos, &i) in nodes.iter().enumerate() {
                let mut n = sub.nodes[i].clone();
                for a in &mut n.args {
                    *a = remap(sub, origin, *a, c, pos)?;
                }
                if let Op::Tristate { en, d } = &mut n.op {
                    *en = remap(sub, origin, *en, c, pos)?;
                    *d = remap(sub, origin, *d, c, pos)?;
                }
                if c == passes {
                    sub.nodes[i] = n;
                } else {
                    n.out = copies[c - 1][pos];
                    sub.nodes.push(n);
                    origin.push(origin[i]);
                }
            }
        }
    }
    Ok(())
}

/// Names the registers whose asynchronous reset is in a combinational loop: the nodes of `sub`
/// (the nodes given to the blaster; `origin` holds the flat node of each) that the topological
/// pass could not order, without the nodes that only read the loop. The verifier treats a
/// register as a cut, so a loop through the reset of a register passes it.
fn loop_diag(
    flat: &Flat,
    sub: &Module,
    origin: &[usize],
    values: &BTreeMap<SigId, Vec<XLit>>,
    refusal: &Refusal,
) -> Diagnostic {
    let live: Vec<usize> = (0..sub.nodes.len()).collect();
    let live = &live;
    let mut def: HashMap<SigId, usize> = HashMap::new();
    for &i in live {
        def.insert(sub.nodes[i].out, i);
    }
    let reads = |i: usize| node_reads(&sub.nodes[i]);
    let mut waiting: HashMap<usize, usize> = HashMap::new();
    let mut users: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut queue = Vec::new();
    for &i in live {
        let mut count = 0;
        for s in reads(i) {
            if values.contains_key(&s) {
                continue;
            }
            count += 1;
            if let Some(&j) = def.get(&s) {
                users.entry(j).or_default().push(i);
            }
        }
        waiting.insert(i, count);
        if count == 0 {
            queue.push(i);
        }
    }
    let mut done: HashSet<usize> = HashSet::new();
    while let Some(i) = queue.pop() {
        done.insert(i);
        for &u in users.get(&i).map(Vec::as_slice).unwrap_or_default() {
            if let Some(w) = waiting.get_mut(&u) {
                *w -= 1;
                if *w == 0 {
                    queue.push(u);
                }
            }
        }
    }
    let mut stuck: HashSet<usize> = live.iter().copied().filter(|i| !done.contains(i)).collect();
    // Peel the nodes that no stuck node reads.
    let mut readers: HashMap<usize, usize> = stuck.iter().map(|i| (*i, 0)).collect();
    for &i in &stuck {
        for s in reads(i) {
            if let Some(j) = def.get(&s).filter(|j| stuck.contains(j)) {
                *readers.entry(*j).or_default() += 1;
            }
        }
    }
    let mut peel: Vec<usize> = readers
        .iter()
        .filter(|(_, c)| **c == 0)
        .map(|(i, _)| *i)
        .collect();
    while let Some(i) = peel.pop() {
        stuck.remove(&i);
        for s in reads(i) {
            let Some(j) = def.get(&s).filter(|j| stuck.contains(j)) else {
                continue;
            };
            if let Some(c) = readers.get_mut(j) {
                *c -= 1;
                if *c == 0 {
                    peel.push(*j);
                }
            }
        }
    }
    let stuck_flat: HashSet<usize> = stuck.iter().map(|i| origin[*i]).collect();
    let regs: Vec<usize> = (0..flat.module.regs.len())
        .filter(|r| flat.reg_mux[*r].is_some_and(|(n, _)| stuck_flat.contains(&n)))
        .collect();
    if regs.is_empty() {
        return Diagnostic::new(EQV0320, refusal.to_string());
    }
    let names: Vec<String> = regs.iter().map(|r| flat.reg_label(*r)).collect();
    Diagnostic::new(
        EQV0322,
        format!(
            "the asynchronous reset of {} depends on the output of the register through \
             combinational logic ({} nodes in the loop)",
            names.join(", "),
            stuck.len()
        ),
    )
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use crate::ir::{Conn, DeclName, Inst, Node, Port, Reg, RegName, Sig};

    fn sig(width: u32, name: Option<&str>) -> Sig {
        Sig {
            width,
            name: name.map(|n| DeclName::parse(n).unwrap_or_else(|e| panic!("{e}"))),
        }
    }

    /// A top module with one flop cell instance whose output `s` feeds `nets` named one-bit
    /// signals, each through a concatenation node (a net that copies the pin).
    fn model(nets: &[&str]) -> Model {
        let name = DeclName::parse("IQ").unwrap_or_else(|e| panic!("{e}"));
        let cell = Module {
            name: "flop".to_owned(),
            ports: vec![Port {
                name: DeclName::parse("Q").unwrap_or_else(|e| panic!("{e}")),
                dir: Dir::Out,
                sig: SigId(0),
            }],
            sigs: vec![sig(1, Some("Q")), sig(1, None)],
            nodes: Vec::new(),
            regs: vec![Reg {
                name: RegName(vec![name]),
                clk: SigId(1),
                edge: Edge::Pos,
                d: SigId(1),
                en: None,
                sync_rst: None,
                async_rst: None,
                init: None,
                q: SigId(0),
            }],
            latches: Vec::new(),
            clock_gates: Vec::new(),
            insts: Vec::new(),
        };
        let mut sigs = vec![sig(1, None)];
        let mut nodes = Vec::new();
        for n in nets {
            sigs.push(sig(1, Some(n)));
            nodes.push(Node {
                op: Op::Concat,
                args: vec![SigId(0)],
                out: SigId(u32::try_from(sigs.len() - 1).unwrap_or(0)),
            });
        }
        let top = Module {
            name: "top".to_owned(),
            ports: Vec::new(),
            sigs,
            nodes,
            regs: Vec::new(),
            latches: Vec::new(),
            clock_gates: Vec::new(),
            insts: vec![Inst {
                name: crate::ir::net_inst_name("f").unwrap(),
                target: InstTarget::Module(ModuleId(1)),
                conns: vec![Conn {
                    port: "Q".to_owned(),
                    dir: Dir::Out,
                    sig: SigId(0),
                }],
            }],
        };
        Model {
            modules: vec![top, cell],
            top: ModuleId(0),
            wires: std::collections::BTreeMap::new(),
        }
    }

    fn names(nets: &[&str]) -> Vec<Option<(String, bool)>> {
        let m = model(nets);
        let flat =
            flatten(&m, Side::Gold, &LeftOut::default()).unwrap_or_else(|_| panic!("flatten"));
        flop_net_names(&m, &flat)
    }

    #[test]
    fn one_net_names_the_flop() {
        assert_eq!(names(&["a"]), vec![Some(("a".to_owned(), false))]);
    }

    #[test]
    fn two_nets_at_the_same_distance_give_no_name() {
        assert_eq!(names(&["a", "b"]), vec![None]);
    }

    #[test]
    fn the_reg_form_of_a_flop_instance_is_read() {
        let n = |p: &str| {
            let p = HierPath::parse(craft_core::hier_name::Form::Flat, p.trim_end_matches('/'))
                .unwrap();
            reg_instance_name(&p)
        };
        assert_eq!(
            n("a/b/rdata_q_reg[0]/"),
            Some("a.b.rdata_q_reg[0]".to_owned())
        );
        assert_eq!(n("m_reg[2][7]/"), Some("m_reg[2][7]".to_owned()));
        assert_eq!(n("st_reg/"), Some("st_reg".to_owned()));
        assert_eq!(n("u/\\x_reg/"), Some("u.\\x_reg".to_owned()));
        assert_eq!(
            n("u/gen.rf_i/g_rf_flops[10].rf_reg_q_reg[0]/"),
            Some("u.gen.rf_i.g_rf_flops[10].rf_reg_q_reg[0]".to_owned())
        );
        for other in [
            "f0/",
            "a/_reg/",
            "q_reg_x/",
            "q_reg[a]/",
            "q_reg[]/",
            "q_reg[1]x/",
            "reg/",
            "g[1].f0/",
            "g[1].c/",
        ] {
            assert_eq!(n(other), None, "{other}");
        }
    }

    #[test]
    fn two_nets_of_one_name_give_that_name() {
        assert_eq!(names(&["a", "a"]), vec![Some(("a".to_owned(), false))]);
    }
}

#[cfg(test)]
mod unroll_tests {
    use super::*;
    use crate::ir::{SelectForm, Sig};

    fn sigs(widths: &[u32]) -> Vec<Sig> {
        widths
            .iter()
            .map(|w| Sig {
                width: *w,
                name: None,
            })
            .collect()
    }

    /// `s = c ? {u & s[hi_bit], n} : {n, n}` with sigs c0 u1 n2 s3 hi4 g5 low6 alt7.
    fn join(hi_bit: u32) -> Module {
        let node = |op, args: &[u32], out| Node {
            op,
            args: args.iter().map(|a| SigId(*a)).collect(),
            out: SigId(out),
        };
        Module {
            name: "top".to_owned(),
            ports: Vec::new(),
            sigs: sigs(&[1, 1, 1, 2, 1, 1, 2, 2]),
            nodes: vec![
                node(
                    Op::Slice {
                        lo: hi_bit,
                        width: 1,
                    },
                    &[3],
                    4,
                ),
                node(Op::And, &[1, 4], 5),
                node(Op::Concat, &[5, 2], 6),
                node(Op::Repl(2), &[2], 7),
                node(
                    Op::Mux {
                        form: SelectForm::Cond,
                    },
                    &[0, 6, 7],
                    3,
                ),
            ],
            regs: Vec::new(),
            latches: Vec::new(),
            clock_gates: Vec::new(),
            insts: Vec::new(),
        }
    }

    fn known() -> BTreeMap<SigId, Vec<XLit>> {
        (0..3)
            .map(|s| (SigId(s), vec![XLit::defined(Lit::FALSE)]))
            .collect()
    }

    #[test]
    fn a_join_that_reads_another_field_is_copied_and_ordered() {
        // The slice reads bit 0 (n): no loop of bits. One backward step: the copy of the bit and the one for the checks.
        let mut m = join(0);
        let mut origin: Vec<usize> = (0..m.nodes.len()).collect();
        let stuck = word_stuck(&m, &known());
        assert_eq!(stuck, [0, 1, 2, 4]);
        let plan = crate::verify::unroll_plan(&m, &stuck, Rules::exact()).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].nodes, [0, 1, 2, 4]);
        assert_eq!(plan[0].passes, 3);
        unroll_cycles(&mut m, &mut origin, &known(), &Rules::exact()).unwrap();
        assert_eq!(word_stuck(&m, &known()), Vec::<usize>::new());
        // The zero placeholder of the join (first read, by the slice) and two copies of four nodes, mapped to their nodes.
        assert_eq!(m.nodes.len(), 5 + 2 * 4 + 1);
        assert_eq!(origin.len(), m.nodes.len());
        assert_eq!(origin[5..], [4, 0, 1, 2, 4, 0, 1, 2, 4]);
    }

    #[test]
    fn a_loop_of_bits_is_left_alone_with_its_bits_named() {
        // The slice reads bit 1, which the `And` drives: s[1] reads itself.
        let mut m = join(1);
        let mut origin: Vec<usize> = (0..m.nodes.len()).collect();
        let stuck = word_stuck(&m, &known());
        let e = crate::verify::unroll_plan(&m, &stuck, Rules::exact()).unwrap_err();
        assert_eq!(
            e,
            "combinational loop through bits sig 3[1], sig 4[0], sig 5[0], sig 6[1]"
        );
        let before = m.clone();
        unroll_cycles(&mut m, &mut origin, &known(), &Rules::exact()).unwrap();
        assert_eq!(m, before);
        assert_eq!(origin.len(), m.nodes.len());
        assert_eq!(word_stuck(&m, &known()), stuck);
    }
}
