//! Recognition of the standard clock gate and the tracing of the clock nets.
//!
//! The clock of a run is the root net. A clock is followed bit by bit: a bit of a signal is a clock
//! net when it is the root, the gated clock of a gate, or the bit of a clock net that wiring or an
//! inverter hands on (`Tracer::carried`): a concatenation, a replication, a part-select with
//! constant bounds, an extension, `~`, or `!` of one bit. The other bits of the same signal
//! are no clocks. Logic with an operand that is known hands a clock on too, when what is left of it is wiring or
//! an inverter: a conditional or a `case` whose selector is known, an `and` with a 1, an `or` with a 0, an
//! exclusive or with either. Known are the constants of the design and the inputs that the run holds, and what
//! follows from them through logic (`Known`). Two gates are recognised:
//!
//! - the standard latch form: a latch transparent while the clock net is low, whose data is the enable
//!   and whose output is read only by `and` nodes with that same clock (`&`, or `&&` of two single bits);
//!   each such `and` output is a gated clock whose enable is the latch data;
//! - a [`crate::ir::ClockGate`] node, whose gated clock is enabled by `en | te`.
//!
//! A run can have several clocks, each a root net with the edges that the run has. Every clock net
//! comes from one of them.
//!
//! A clock net clocks a register, enters a gate, passes through an instance port, and drives a clock pin of a
//! library cell or an output port. Where anything else reads one, it reads its level, which a free value of the port
//! gives in each step (`levels`).
//!
//! # Inverters
//!
//! The inverse of a clock net rises when the net falls (IEEE 1800-2023 9.4.2, Table 9-2), and the inverse
//! of the inverse is the net again. So a net has a phase, whether it falls when its root rises
//! (`Net::falls`), and nothing else changes. A register on it is on the edge of the root that the phase
//! gives. A gate on an inverted clock is the gate of a clock that happens to be the inverse: its latch
//! is transparent while the inverse is low, so while the root is high, and it holds the enable from
//! before the falling edge of the root.
//!
//! # The enable of a gated clock
//!
//! The latch holds the enable that it saw while its clock was low, so a rising edge of the gated clock is
//! there exactly when the enable of the step with that edge is 1. The enable of a net is the and of
//! the enables on the way from the root. `Net::gate` is the edge of the root at which they are read.
//! The gated clock goes back with its clock when the enable was 1 at that edge. A step has the
//! enable of now, and between the two edges an input or another register can change it. So what waits for the
//! other edge, a register or a further gate, reads the enable that the latch holds (`levels`).
//!
//! A clock pin of a cell and an output port show the whole wave of the net, both edges of it. Two waves of
//! one root, one phase and one gate edge are equal when the enables are equal at each edge that opens the
//! gate, because the latch holds that value until the next one. `crate::miter` compares the first three
//! and makes a claim about the enables.
//!
//! Cost: linear in the flattened design, plus one pass per level of gates that clock gates.

#![allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "bits a, b, d, e, g, s are the names of the rules; Rules is passed by reference like in the blasters"
)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use craft_api::diag::Diagnostic;

use crate::codes::{EQV0314, EQV0317, EQV0318, EQV0344};
use crate::ir::{Edge, Level, Model, Op, SigId};
use crate::rules::Rules;
use crate::seq::{Flat, NodeKind, wire_source};

mod known;
pub(crate) mod levels;
mod made;
use known::{Known, Left};

/// A bit of a signal of the flattened design.
pub(crate) type At = (SigId, u32);

/// How a root or a gated clock comes about. The clock of a gate is given by its [`Net::base`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NetSrc {
    Root,
    /// The `and` of a standard latch gate: the clock and the latch.
    Latch {
        src: SigId,
        latch: usize,
        /// The signal of the clock: the operand of the `and`.
        on: SigId,
    },
    /// A clock gate node.
    Gate {
        src: SigId,
        gate: usize,
    },
    /// A bare `clk & enable` without a latch (only under the seeded fault).
    Bare {
        src: SigId,
        other: SigId,
    },
}

/// A bit that is a clock.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Net {
    /// The root or the gated clock that it is a copy or the inverse of. Its enable is the enable of the net.
    pub base: SigId,
    /// Whether it is the inverse of `base`.
    inverted: bool,
    /// The clock of the run, by position.
    pub root: usize,
    /// Whether it falls when the root rises.
    pub falls: bool,
    /// The edge of the root at which the enables of the gates on the way are read; `None` without a gate.
    pub gate: Option<Edge>,
}

impl Net {
    /// The edge of the root that gives the edge `e` of this net.
    pub(crate) fn edge(self, e: Edge) -> Edge {
        if self.falls { flip(e) } else { e }
    }

    /// Whether it is its root, as wiring hands it on.
    pub(crate) fn is_copy(self) -> bool {
        self.gate.is_none() && !self.falls
    }

    /// Whether the edge `e` of this net comes when the enable of the step with it is 1.
    fn reads_enable_at(self, e: Edge) -> bool {
        self.gate.is_none_or(|g| g == self.edge(e))
    }
}

/// The traced nets.
#[derive(Debug, Default)]
pub(crate) struct Gates {
    pub nets: BTreeMap<At, Net>,
    /// The roots and the gated clocks, each after the one it comes from.
    pub order: Vec<(SigId, NetSrc)>,
    /// The nodes that are not blasted: wiring and inverters whose bits are all clocks, and the `and` nodes
    /// of the gates.
    pub skip_node: Vec<bool>,
    /// The signals of clocks that a node which is blasted reads: wiring with other bits beside a clock.
    /// Nothing reads the bits of the clock there, so it has no value.
    pub beside: Vec<SigId>,
    /// The clocks of the run whose level something reads, by position ([`levels`]).
    pub levels: BTreeSet<usize>,
    /// For a clock of the run and an edge of it, falling with `true`, at which a gate opens whose clock something reads:
    /// the signal that says whether the latches of these gates still follow their enables ([`levels`]).
    pub opens: BTreeMap<(usize, bool), SigId>,
    /// The registers on the closing edge of a gated clock, each with the signal that says whether the edge comes.
    pub late_regs: BTreeMap<usize, SigId>,
    /// The gated clocks whose gate is on the closing edge of another one, with the same signal for their rising edge.
    pub late: BTreeMap<SigId, SigId>,
    /// Those gated clocks and what is gated from them. Their two edges do not depend on one enable.
    pub uneven: BTreeSet<SigId>,
    /// For each made clock, by position, the clocks of the run whose level its logic reads.
    pub made_from: BTreeMap<usize, BTreeSet<usize>>,
}

impl Gates {
    /// The clock on the one-bit signal `s`.
    pub(crate) fn net(&self, s: SigId) -> Option<Net> {
        self.nets.get(&(s, 0)).copied()
    }
}

/// A clock of the run: its net and the edges that a register may use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Root {
    /// The signal that stands for the clock.
    pub sig: SigId,
    /// The bit that is the clock: `sig` itself for a port, and for a made clock the bit that `sig` copies.
    pub at: At,
    pub pos: bool,
    pub neg: bool,
}

impl Root {
    /// The clock on the port `sig`.
    pub(crate) fn port(sig: SigId, (pos, neg): (bool, bool)) -> Root {
        let at = (sig, 0);
        Root { sig, at, pos, neg }
    }

    /// The clock that something in the design makes, with the signal `sig` of its own.
    pub(crate) fn made(at: At, sig: SigId) -> Root {
        let (pos, neg) = (true, true);
        Root { sig, at, pos, neg }
    }

    /// Whether something in the design makes it.
    pub(crate) fn is_made(&self) -> bool {
        self.sig != self.at.0
    }

    fn has(self, edge: Edge) -> bool {
        match edge {
            Edge::Pos => self.pos,
            Edge::Neg => self.neg,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Read {
    Node(u32),
    Tri(u32),
    RegClk(u32),
    /// 0 data, 1 enable, 2 synchronous reset, 3 asynchronous reset.
    RegData(u32, u8),
    LatchEn(u32),
    LatchD(u32),
    GateClk(u32),
    /// 0 enable, 1 test enable.
    GateData(u32, u8),
    Cell(u32),
    /// A clock pin of a library cell instance (`Flat::cell_clock`).
    CellClock(u32),
    Out(u32),
}

fn u(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

#[cfg(feature = "mutation-controls")]
fn latch_ignored(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::ClockGateLatchIgnored)
}

#[cfg(not(feature = "mutation-controls"))]
fn latch_ignored(_rules: &Rules) -> bool {
    false
}

/// Whether the seeded fault that takes `||` for the `and` of a gate is on.
#[cfg(feature = "mutation-controls")]
fn or_is_a_gate(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::ClockGateTakesOr)
}

#[cfg(not(feature = "mutation-controls"))]
fn or_is_a_gate(_rules: &Rules) -> bool {
    false
}

/// Whether the seeded fault that takes the bits of a concatenation from the wrong end is on.
#[cfg(feature = "mutation-controls")]
fn swaps_bits(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::ClockVectorSwapsBits)
}

#[cfg(not(feature = "mutation-controls"))]
fn swaps_bits(_rules: &Rules) -> bool {
    false
}

/// Whether the seeded fault that takes the inverse of a clock for the clock is on.
#[cfg(feature = "mutation-controls")]
fn drops_inversion(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::ClockInverterDropped)
}

#[cfg(not(feature = "mutation-controls"))]
fn drops_inversion(_rules: &Rules) -> bool {
    false
}

/// Whether the seeded fault that reads a known selector as its inverse is on.
#[cfg(feature = "mutation-controls")]
fn swaps_known_select(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::ClockSelectInverted)
}

#[cfg(not(feature = "mutation-controls"))]
fn swaps_known_select(_rules: &Rules) -> bool {
    false
}

/// The table of reads: every use of a signal, sorted by signal, the bit and the reader. A part-select of
/// one bit is a read of that bit; every other use is one of the whole signal ([`WHOLE`]).
type Reads = Vec<(SigId, u32, Read)>;
const WHOLE: u32 = u32::MAX;

/// The uses of signal `s` that are entered for `bit`.
fn entered(reads: &Reads, s: SigId, bit: u32) -> &[(SigId, u32, Read)] {
    let lo = reads.partition_point(|r| (r.0, r.1) < (s, bit));
    let hi = reads.partition_point(|r| (r.0, r.1) <= (s, bit));
    &reads[lo..hi]
}

/// The uses that read bit `b` of signal `s`, in the order of the readers.
fn reads_of(reads: &Reads, (s, b): At) -> Vec<Read> {
    let all = entered(reads, s, b).iter().chain(entered(reads, s, WHOLE));
    let mut all: Vec<Read> = all.map(|r| r.2).collect();
    all.sort_unstable();
    all
}

struct Tracer<'a> {
    flat: &'a Flat,
    roots: &'a [Root],
    rules: &'a Rules,
    reads: Reads,
    latch_of_q: HashMap<SigId, usize>,
    gate_of_gclk: HashMap<SigId, usize>,
    gates: Gates,
    /// For each concatenation that was looked at the lowest bits of each operand.
    offsets: BTreeMap<usize, BTreeMap<SigId, Vec<u32>>>,
    /// Whether a node hands a clock on.
    carries: Vec<bool>,
    /// The nodes with known operands that hand one bit of a clock on and read another one as data.
    mixes: BTreeSet<usize>,
    known: Known<'a>,
    queue: VecDeque<At>,
}

impl Tracer<'_> {
    fn add_root(&mut self, r: &Root, root: usize) {
        let sig = r.sig;
        let net = Net {
            base: sig,
            inverted: false,
            root,
            falls: false,
            gate: None,
        };
        if !self.gates.nets.contains_key(&(sig, 0)) {
            self.gates.order.push((sig, NetSrc::Root));
        }
        self.add((sig, 0), net);
        self.add(r.at, net);
    }

    fn add(&mut self, at: At, net: Net) {
        if let std::collections::btree_map::Entry::Vacant(e) = self.gates.nets.entry(at) {
            e.insert(net);
            self.queue.push_back(at);
        }
    }

    /// Adds the output `out` of a gate on `net`.
    fn add_gate(&mut self, out: SigId, net: Net, src: NetSrc) {
        if self.gates.nets.contains_key(&(out, 0)) {
            return;
        }
        self.gates.order.push((out, src));
        let gated = Net {
            base: out,
            inverted: false,
            gate: Some(net.edge(Edge::Pos)),
            ..net
        };
        self.add((out, 0), gated);
    }

    fn is_identity(&self, i: usize) -> bool {
        let n = &self.flat.module.nodes[i];
        let one_bit = |s: SigId| self.flat.width(s) == 1;
        n.args.len() == 1
            && one_bit(n.args[0])
            && one_bit(n.out)
            && matches!(
                n.op,
                Op::Concat
                    | Op::Repl(1)
                    | Op::Ext { width: 1, .. }
                    | Op::Slice { lo: 0, width: 1 }
                    | Op::RedOr
            )
    }

    /// The bits of the output of node `i` that are bit `b` of its operand `s`, or the inverse of it (`true`).
    /// `None` for a node that is neither wiring nor an inverter and is not one by its known operands either.
    ///
    /// IEEE 1800-2023: the first operand of a concatenation is the leftmost part (11.4.12), a replication
    /// repeats its operand (11.4.12.1), a part-select with constant bounds takes the bits between them
    /// (11.5.1), an extension keeps the bits and repeats the sign bit or zeros above them (10.7), `~` inverts
    /// each bit (11.4.8), `!` of one bit is its inverse (11.4.7) and `|` of one bit is the bit (11.4.9).
    fn carried(&mut self, i: usize, (s, b): At) -> Option<Vec<(u32, bool)>> {
        let flat = self.flat;
        let n = &flat.module.nodes[i];
        let w = flat.width(s);
        let swaps = swaps_bits(self.rules);
        let not = !drops_inversion(self.rules);
        Some(match n.op {
            Op::Concat => {
                let offsets = self.offsets.entry(i).or_insert_with(|| {
                    let mut of: BTreeMap<SigId, Vec<u32>> = BTreeMap::new();
                    let mut lo = 0;
                    let mut put = |a: &SigId| {
                        of.entry(*a).or_default().push(lo);
                        lo += flat.width(*a);
                    };
                    if swaps {
                        n.args.iter().for_each(&mut put);
                    } else {
                        n.args.iter().rev().for_each(&mut put);
                    }
                    of
                });
                let of = offsets.get(&s).map_or(&[][..], Vec::as_slice);
                of.iter().map(|lo| (lo + b, false)).collect()
            }
            Op::Repl(times) => (0..times).map(|k| (k * w + b, false)).collect(),
            Op::Slice { lo, width } => {
                let at = b.checked_sub(lo).filter(|at| *at < width);
                at.map(|at| (at, false)).into_iter().collect()
            }
            Op::Ext { signed, width } => {
                let sign = if signed && b + 1 == w { w..width } else { 0..0 };
                std::iter::once(b).chain(sign).map(|b| (b, false)).collect()
            }
            Op::Not => vec![(b, not)],
            Op::LogNot if w == 1 => vec![(0, not)],
            Op::RedOr if w == 1 => vec![(0, false)],
            _ => {
                return match self.known.left(i, (s, b))? {
                    Left::Nothing => Some(Vec::new()),
                    Left::Copy(inverse) => Some(vec![(b, inverse)]),
                };
            }
        })
    }

    fn drain(&mut self) {
        while let Some(at) = self.queue.pop_front() {
            let net = self.gates.nets[&at];
            for r in reads_of(&self.reads, at) {
                match r {
                    Read::Node(i) => self.pass(i as usize, at, net),
                    Read::GateClk(g) => {
                        let gate = g as usize;
                        let src = net.base;
                        let gclk = self.flat.module.clock_gates[gate].gclk;
                        self.add_gate(gclk, net, NetSrc::Gate { src, gate });
                    }
                    _ => {}
                }
            }
        }
    }

    /// Takes the clock `net` at `at` through node `i`.
    fn pass(&mut self, i: usize, at: At, net: Net) {
        let n = &self.flat.module.nodes[i];
        if let Some(bits) = self.carried(i, at) {
            self.carries[i] = true;
            for (b, inverse) in bits {
                let net = Net {
                    inverted: net.inverted != inverse,
                    falls: net.falls != inverse,
                    ..net
                };
                self.add((n.out, b), net);
            }
            return;
        }
        self.mixes.insert(i);
        if latch_ignored(self.rules)
            && matches!(n.op, Op::And)
            && n.args.len() == 2
            && self.flat.width(n.out) == 1
        {
            let other = n.args[usize::from(n.args[0] == at.0)];
            if !self.latch_of_q.contains_key(&other) && !self.gates.nets.contains_key(&(other, 0)) {
                self.gates.skip_node[i] = true;
                let src = net.base;
                self.add_gate(n.out, net, NetSrc::Bare { src, other });
            }
        }
    }

    /// Finds the nodes that only hand clocks on, and the clocks that the other nodes read.
    fn finish(&mut self) {
        let nodes = &self.flat.module.nodes;
        // The trace names a node only when each bit of a clock that it reads is handed on.
        for i in &self.mixes {
            self.carries[*i] = false;
        }
        for (i, n) in nodes.iter().enumerate().filter(|(i, _)| self.carries[*i]) {
            // The value of a made clock is its logic, so what hands it on is logic too.
            let has_none = |b: u32| {
                let net = self.gates.nets.get(&(n.out, b));
                net.is_some_and(|n| !self.has_value(*n))
            };
            if (0..self.flat.width(n.out)).all(has_none) {
                self.gates.skip_node[i] = true;
            }
        }
        let own = self.gates.order.iter().map(|o| o.0);
        let skipped = nodes.iter().zip(&self.gates.skip_node).filter(|n| *n.1);
        let without: BTreeSet<SigId> = own.chain(skipped.map(|(n, _)| n.out)).collect();
        let mut beside: BTreeSet<SigId> = BTreeSet::new();
        for (i, n) in nodes.iter().enumerate() {
            if self.carries[i] && !self.gates.skip_node[i] {
                beside.extend(n.args.iter().filter(|a| without.contains(a)));
            }
        }
        self.gates.beside = beside.into_iter().collect();
    }

    /// Whether a net has a value like any signal: a made clock that no gate is on the way of.
    fn has_value(&self, n: Net) -> bool {
        n.gate.is_none() && self.roots[n.root].is_made()
    }

    /// Tries to recognise latch `l` as the latch of a standard gate. The output of the latch may
    /// pass identity copies (a one-bit concatenation, as the mapping of a variable writes) before
    /// the `and`; the copies are dropped with the gate.
    ///
    /// The latch has to be transparent while the clock operand of the `and` is low, and the edge at which that
    /// operand rises has to be one of the run.
    fn try_latch(&mut self, l: usize) -> bool {
        let lt = &self.flat.module.latches[l];
        let q = lt.q;
        let Some(en) = self.gates.net(lt.en) else {
            return false;
        };
        // The clock operand is the enable of the latch or its inverse, and opens the latch while it is low.
        let opens = |clk: Net| {
            let inverse = clk.inverted != en.inverted;
            clk.base == en.base && inverse == (lt.en_level == Level::High)
        };
        let mut readers: Vec<(SigId, Read)> = Vec::new();
        let mut copies: Vec<usize> = Vec::new();
        let mut work = vec![q];
        while let Some(s) = work.pop() {
            for r in reads_of(&self.reads, (s, 0)) {
                match r {
                    Read::Node(i) if self.is_identity(i as usize) => {
                        copies.push(i as usize);
                        work.push(self.flat.module.nodes[i as usize].out);
                    }
                    _ => readers.push((s, r)),
                }
            }
        }
        if readers.is_empty() {
            return false;
        }
        let mut ands = Vec::new();
        for (from, r) in readers {
            let Read::Node(i) = r else {
                return false;
            };
            let node = &self.flat.module.nodes[i as usize];
            // `&&` of two single bits is `&` of them, x included (IEEE 1800-2023 11.4.7, 11.4.8).
            let and = match node.op {
                Op::And => self.flat.width(node.out) == 1,
                Op::LogOr if or_is_a_gate(self.rules) => true,
                Op::LogAnd => node.args.iter().all(|a| self.flat.width(*a) == 1),
                _ => false,
            };
            if !and || node.args.len() != 2 {
                return false;
            }
            let (a, b) = (node.args[0], node.args[1]);
            let other = if a == from {
                b
            } else if b == from {
                a
            } else {
                return false;
            };
            let Some(clk) = self.gates.net(other).filter(|c| other != from && opens(*c)) else {
                return false;
            };
            if !self.roots[clk.root].has(clk.edge(Edge::Pos)) {
                return false;
            }
            ands.push((i as usize, clk, node.out, other));
        }
        for i in copies {
            self.gates.skip_node[i] = true;
        }
        for (i, clk, out, on) in ands {
            self.gates.skip_node[i] = true;
            let src = clk.base;
            self.add_gate(out, clk, NetSrc::Latch { src, latch: l, on });
        }
        true
    }
}

/// The table of reads: every use of a signal, sorted by signal. The operands of the merge nodes
/// that stand for an asynchronous reset are not reads: the register reads its reset.
fn build_reads(flat: &Flat) -> Reads {
    let fm = &flat.module;
    let mut reads: Reads = Vec::new();
    for (i, n) in fm.nodes.iter().enumerate() {
        if flat.node_kind[i] != NodeKind::Plain {
            continue;
        }
        let bit = match n.op {
            Op::Slice { lo, width: 1 } => lo,
            _ => WHOLE,
        };
        for a in &n.args {
            reads.push((*a, bit, Read::Node(u(i))));
        }
        if let Op::Tristate { en, d } = n.op {
            reads.push((en, WHOLE, Read::Tri(u(i))));
            reads.push((d, WHOLE, Read::Tri(u(i))));
        }
    }
    for (i, r) in fm.regs.iter().enumerate() {
        reads.push((r.clk, WHOLE, Read::RegClk(u(i))));
        reads.push((r.d, WHOLE, Read::RegData(u(i), 0)));
        if let Some(e) = r.en {
            reads.push((e, WHOLE, Read::RegData(u(i), 1)));
        }
        if let Some((s, _)) = &r.sync_rst {
            reads.push((*s, WHOLE, Read::RegData(u(i), 2)));
        }
        if let Some((s, _, _)) = &r.async_rst {
            reads.push((*s, WHOLE, Read::RegData(u(i), 3)));
        }
    }
    for (i, l) in fm.latches.iter().enumerate() {
        reads.push((l.en, WHOLE, Read::LatchEn(u(i))));
        reads.push((l.d, WHOLE, Read::LatchD(u(i))));
    }
    for (i, g) in fm.clock_gates.iter().enumerate() {
        reads.push((g.clk, WHOLE, Read::GateClk(u(i))));
        reads.push((g.en, WHOLE, Read::GateData(u(i), 0)));
        reads.push((g.te, WHOLE, Read::GateData(u(i), 1)));
    }
    for (i, c) in flat.cell_in.iter().enumerate() {
        reads.push((c.3, WHOLE, Read::Cell(u(i))));
    }
    for (i, c) in flat.cell_clock.iter().enumerate() {
        reads.push((c.3, WHOLE, Read::CellClock(u(i))));
    }
    for (i, o) in flat.outputs.iter().enumerate() {
        reads.push((o.1, WHOLE, Read::Out(u(i))));
    }
    reads.sort_unstable();
    reads.dedup();
    reads
}

fn flip(e: Edge) -> Edge {
    match e {
        Edge::Pos => Edge::Neg,
        Edge::Neg => Edge::Pos,
    }
}

/// The input port of the top, or the bit of one, that the one-bit signal `s` comes from through wiring, inverters
/// and clock gates, as a run names it ([`crate::clock_bits`]).
fn port_behind(flat: &Flat, driver: &HashMap<SigId, usize>, mut s: SigId) -> Option<String> {
    let fm = &flat.module;
    let mut b = 0;
    // A chain is no longer than the design, and a cycle ends here too.
    for _ in 0..=fm.sigs.len() {
        if let Some((name, _)) = flat.inputs.iter().find(|i| i.1 == s) {
            let is_bit = flat.width(s) > 1;
            return Some(if is_bit {
                format!("{name}[{b}]")
            } else {
                name.clone()
            });
        }
        (s, b) = if let Some(g) = fm.clock_gates.iter().find(|g| g.gclk == s) {
            (g.clk, 0)
        } else {
            wire_source(fm, *driver.get(&s)?, b)?
        };
    }
    None
}

/// Traces the clock nets from `roots`. Gives the latches of the gates too.
fn follow<'a>(
    flat: &'a Flat,
    roots: &'a [Root],
    held: &[(String, bool)],
    rules: &'a Rules,
) -> (Tracer<'a>, BTreeSet<usize>) {
    let fm = &flat.module;
    let node_count = fm.nodes.len();
    let mut t = Tracer {
        flat,
        roots,
        rules,
        reads: build_reads(flat),
        latch_of_q: fm.latches.iter().zip(0..).map(|(l, i)| (l.q, i)).collect(),
        gate_of_gclk: { fm.clock_gates.iter().zip(0..) }
            .map(|(g, i)| (g.gclk, i))
            .collect(),
        gates: Gates {
            skip_node: vec![false; node_count],
            ..Gates::default()
        },
        offsets: BTreeMap::new(),
        carries: vec![false; node_count],
        mixes: BTreeSet::new(),
        known: Known::new(flat, held, swaps_known_select(rules)),
        queue: VecDeque::new(),
    };
    for (r, k) in roots.iter().zip(0..) {
        t.add_root(r, k);
    }
    t.drain();
    let mut recognised: BTreeSet<usize> = BTreeSet::new();
    loop {
        let mut progress = false;
        for l in 0..fm.latches.len() {
            if !recognised.contains(&l) && t.try_latch(l) {
                recognised.insert(l);
                progress = true;
            }
        }
        t.drain();
        if !progress {
            break;
        }
    }
    (t, recognised)
}

/// Traces the clock nets from `roots` and reports every violation of the clock rules. `held` has the input ports
/// that the run holds, with their values. Gives the clocks too that something reads as data. With `may_make` the
/// clocks that the design makes are among the roots ([`made_roots`]), so logic that a clock goes into is no error.
pub(crate) fn trace(
    flat: &Flat,
    model: &Model,
    (roots, may_make): (&[Root], bool),
    held: &[(String, bool)],
    rules: &Rules,
) -> Result<(Gates, Vec<SigId>), Vec<Diagnostic>> {
    let fm = &flat.module;
    let (mut t, recognised) = follow(flat, roots, held, rules);
    t.finish();
    for (r, k) in roots.iter().zip(0..).filter(|r| r.0.is_made()) {
        let from = t.ports_of(r.at);
        t.gates.made_from.insert(k, from);
    }

    let mut diags = Vec::new();
    // Latches that are not the latch of a standard gate.
    for l in 0..fm.latches.len() {
        if !recognised.contains(&l) {
            diags.push(Diagnostic::new(
                EQV0314,
                format!(
                    "{} is not in the standard clock gate form (transparent while its clock \
                     is low, which rises at an edge of the run, output read only by an `and` with \
                     that clock); it is a latch of module `{}`",
                    flat.latch_label(l),
                    model.modules[flat.path_mod[flat.latch_org[l].path as usize].index()].name
                ),
            ));
        }
    }

    // The signals that feed a clock input, and the signals derived from a clock net by logic.
    let mut driver: HashMap<SigId, usize> = HashMap::new();
    for (i, n) in fm.nodes.iter().enumerate() {
        driver.insert(n.out, i);
    }
    let mut feeds: HashSet<SigId> = HashSet::new();
    let mut work: Vec<SigId> = Vec::new();
    for r in &fm.regs {
        work.push(r.clk);
    }
    for g in &fm.clock_gates {
        work.push(g.clk);
    }
    for (l, lt) in fm.latches.iter().enumerate() {
        if recognised.contains(&l) {
            continue;
        }
        work.push(lt.en);
    }
    while let Some(s) = work.pop() {
        if !feeds.insert(s) {
            continue;
        }
        if let Some(&i) = driver.get(&s).filter(|i| !t.gates.skip_node[**i]) {
            work.extend(fm.nodes[i].args.iter().copied());
        }
    }
    // Wiring hands the bits of a clock on as clocks, and its other bits come from none.
    let clocks: BTreeSet<SigId> = t.gates.nets.keys().map(|at| at.0).collect();
    // A part-select that hands no clock on takes other bits.
    let hands_on = |i: usize| {
        let is_select = matches!(fm.nodes[i].op, Op::Slice { .. });
        is_select || t.gates.skip_node[i] || t.carries[i]
    };
    let mut derived: HashSet<SigId> = HashSet::new();
    let mut work: Vec<SigId> = clocks.iter().copied().collect();
    while let Some(s) = work.pop() {
        let lo = t.reads.partition_point(|r| r.0 < s);
        for r in t.reads[lo..].iter().take_while(|r| r.0 == s) {
            if let Read::Node(i) = r.2 {
                let n = &fm.nodes[i as usize];
                if !(clocks.contains(&s) && hands_on(i as usize)) && derived.insert(n.out) {
                    work.push(n.out);
                }
            }
        }
    }

    // A part-select of one bit is wiring, so what is left reads the whole signal.
    let is_made = |s: SigId| {
        let mut nets = t.gates.nets.range((s, 0)..=(s, u32::MAX));
        nets.any(|(_, n)| roots[n.root].is_made())
    };
    let mut read: Vec<SigId> = Vec::new();
    for n in clocks {
        for r in entered(&t.reads, n, WHOLE) {
            match r.2 {
                Read::Node(i) => {
                    let i = i as usize;
                    if hands_on(i) {
                        continue;
                    }
                    if !may_make && feeds.contains(&fm.nodes[i].out) {
                        diags.push(Diagnostic::new(
                            EQV0318,
                            format!(
                                "{} reads the clock net (sig {}) and its result reaches a \
                                 clock input; only wiring, inverters, standard clock \
                                 gates and choices with a known selector may carry a clock",
                                flat.node_label(i),
                                n.0
                            ),
                        ));
                        continue;
                    }
                    read.push(n);
                }
                Read::RegClk(i) => {
                    let r = &fm.regs[i as usize];
                    // A signal that clocks a register has one bit.
                    let Some(net) = t.gates.net(n) else { continue };
                    let edge = net.edge(r.edge);
                    if !roots[net.root].has(edge) {
                        diags.push(Diagnostic::new(
                            EQV0317,
                            format!(
                                "{} is clocked on the {edge:?} edge, but the run uses the {:?} edge",
                                flat.reg_label(i as usize),
                                flip(edge)
                            ),
                        ));
                    }
                }
                // The value of a made clock, and what a gate leaves of it, is a value like others.
                Read::Out(_) if is_made(n) => read.push(n),
                // A latch that is not a gate latch is reported as EQV0314. `crate::miter` compares a pin and
                // a port with the other design.
                Read::LatchEn(_) | Read::GateClk(_) | Read::CellClock(_) | Read::Out(_) => {}
                _ => read.push(n),
            }
        }
    }
    // Registers and gates on something that is not a clock net of this run.
    let unknown = |s: &SigId| t.gates.net(*s).is_none() && !derived.contains(s);
    let regs = fm.regs.iter().enumerate().map(|(i, r)| (r.clk, i, true));
    let gates = fm.clock_gates.iter().enumerate();
    let gates = gates.map(|(i, g)| (g.clk, i, false));
    // One message for each net: the first item on it and how many more there are.
    let mut missing: BTreeMap<SigId, (String, usize)> = BTreeMap::new();
    for (clk, i, is_reg) in regs.chain(gates).filter(|x| unknown(&x.0)) {
        if let Some((_, more)) = missing.get_mut(&clk) {
            *more += 1;
            continue;
        }
        let label = if is_reg {
            flat.reg_label(i)
        } else {
            flat.gate_label(i)
        };
        missing.insert(clk, (label, 0));
    }
    for (clk, (label, more)) in missing {
        let mut text =
            format!("{label} is not clocked by a clock of the run or a clock gated from it");
        if let Some(port) = port_behind(flat, &driver, clk) {
            text.push_str(": the run does not name the input port `");
            text.push_str(&port);
            text.push_str("` that clocks it");
        } else {
            text.push_str(": no input port clocks it, but a register, logic or a constant does");
        }
        if more > 0 {
            text = format!("{text}; {more} more registers and clock gates are on this net");
        }
        diags.push(Diagnostic::new(EQV0317, text));
    }
    let is_clock = |s: SigId| t.gates.net(s).is_some() && flat.width(s) == 1;
    for (path, inst, port, sig) in &flat.cell_clock {
        if !is_clock(*sig) && !derived.contains(sig) {
            diags.push(Diagnostic::new(
                EQV0344,
                format!(
                    "clock pin `{port}` of library cell instance `{}{}` is not on a clock of the run",
                    flat.paths[*path as usize],
                    inst.as_flat()
                ),
            ));
        }
    }
    // Whatever the messages say, nothing on a net that is no clock is lost.
    let on = { fm.regs.iter().map(|r| r.clk) }.chain(fm.clock_gates.iter().map(|g| g.clk));
    let mut on = on.chain(flat.cell_clock.iter().map(|c| c.3));
    if let Some(s) = on.find(|s| diags.is_empty() && !is_clock(*s)) {
        let text = format!(
            "a clock input is on sig {}, which is no clock of the run",
            s.0
        );
        diags.push(Diagnostic::new(EQV0318, text));
    }
    if diags.is_empty() {
        read.dedup();
        Ok((t.gates, read))
    } else {
        Err(diags)
    }
}

/// Finds the clocks that the design makes and gives each a one-bit signal of its own, a copy of the bit that it comes
/// from. `ports` are the clocks of the run.
pub(crate) fn made_roots(
    flat: &mut Flat,
    ports: &[Root],
    held: &[(String, bool)],
    rules: &Rules,
) -> Vec<Root> {
    let mut out = Vec::new();
    for at in made::find(flat, ports, held, rules) {
        let sig = levels::copy_of(flat, at);
        out.push(Root::made(at, sig));
    }
    out
}
