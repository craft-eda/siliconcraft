//! Recognition of the standard clock gate and the tracing of the clock nets.
//!
//! The clock of a run is the root net. A clock net is the root, an identity copy of a clock net
//! (a one-operand concatenation, a replication by 1, an extension or slice to the same single
//! bit), or the gated clock of a gate. Two gates are recognised:
//!
//! - the standard latch form: a latch transparent while the clock is low (positive edge only)
//!   whose data is the enable and whose output is read only by `and` nodes with that same clock (`&`,
//!   or `&&` of two single bits);
//!   each such `and` output is a gated clock whose enable is the latch data;
//! - a [`crate::ir::ClockGate`] node, whose gated clock is enabled by `en | te`.
//!
//! A run can have several clocks, each a root net with the edges that the run has. Every clock net
//! comes from one of them.
//!
//! A clock net has no value inside a step: it may clock a register, enter a
//! gate or pass through an instance port, and nothing else. A gated clock edge is present in a
//! step exactly when the enable of the gate is 1 in that step (the latch holds the enable that
//! it saw while the clock was low, which is the enable of the step). The enable of a net is the
//! and of the enables on the way from the root. The gated clock falls with the clock when the
//! enable was 1 at the rising edge before. A step has the enable of now, and between the two edges
//! an input or another register can change it. So a register on the falling edge of a gated clock is refused
//! (`EQV0364`), also in a run with one clock.
//!
//! Cost: linear in the flattened design, plus one pass per level of gates that clock gates.

#![allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "bits a, b, d, e, g, s are the names of the rules; Rules is passed by reference like in the blasters"
)]

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use sc_api::diag::Diagnostic;

use crate::codes::{EQV0314, EQV0316, EQV0317, EQV0318, EQV0344, EQV0348, EQV0364};
use crate::ir::{Edge, Level, Model, Op, SigId};
use crate::rules::Rules;
use crate::seq::{Flat, NodeKind};

/// How a clock net comes about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NetSrc {
    Root,
    /// An identity copy.
    Alias(SigId),
    /// The `and` of a standard latch gate: the clock net and the latch.
    Latch {
        src: SigId,
        latch: usize,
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

/// The traced nets.
#[derive(Debug, Default)]
pub(crate) struct Gates {
    pub nets: BTreeMap<SigId, NetSrc>,
    /// The nets, each after the net it comes from.
    pub order: Vec<SigId>,
    /// The nodes that are not blasted: identity copies of nets and the gates' `and` nodes.
    pub skip_node: Vec<bool>,
    /// For each net the root that it comes from, by position, and whether a gate is between.
    pub from: BTreeMap<SigId, (usize, bool)>,
}

/// A clock of the run: its net and the edges that a register may use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Root {
    pub sig: SigId,
    pub pos: bool,
    pub neg: bool,
}

impl Root {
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

struct Tracer<'a> {
    flat: &'a mut Flat,
    reads: Vec<(SigId, Read)>,
    latch_of_q: HashMap<SigId, usize>,
    gates: Gates,
    canon: HashMap<SigId, SigId>,
    queue: VecDeque<SigId>,
}

impl Tracer<'_> {
    fn reads_of(&self, s: SigId) -> &[(SigId, Read)] {
        let lo = self.reads.partition_point(|(k, _)| *k < s);
        let hi = self.reads.partition_point(|(k, _)| *k <= s);
        &self.reads[lo..hi]
    }

    fn add_root(&mut self, sig: SigId, root: usize) {
        if !self.gates.nets.contains_key(&sig) {
            self.gates.from.insert(sig, (root, false));
            self.add(sig, NetSrc::Root);
        }
    }

    fn add(&mut self, sig: SigId, src: NetSrc) {
        if self.gates.nets.contains_key(&sig) {
            return;
        }
        let from = match src {
            NetSrc::Root => None,
            NetSrc::Alias(s) => Some(self.gates.from[&s]),
            NetSrc::Latch { src, .. } | NetSrc::Gate { src, .. } | NetSrc::Bare { src, .. } => {
                Some((self.gates.from[&src].0, true))
            }
        };
        if let Some(from) = from {
            self.gates.from.insert(sig, from);
        }
        let canon = match src {
            NetSrc::Alias(s) => self.canon[&s],
            _ => sig,
        };
        self.canon.insert(sig, canon);
        self.gates.nets.insert(sig, src);
        self.gates.order.push(sig);
        self.queue.push_back(sig);
    }

    fn is_identity(&self, i: usize) -> bool {
        let n = &self.flat.module.nodes[i];
        let one_bit = |s: SigId| self.flat.width(s) == 1;
        n.args.len() == 1
            && one_bit(n.args[0])
            && one_bit(n.out)
            && matches!(
                n.op,
                Op::Concat | Op::Repl(1) | Op::Ext { width: 1, .. } | Op::Slice { lo: 0, width: 1 }
            )
    }

    fn drain(&mut self, rules: &Rules) {
        while let Some(n) = self.queue.pop_front() {
            let reads: Vec<(SigId, Read)> = self.reads_of(n).to_vec();
            for (_, r) in reads {
                match r {
                    Read::Node(i) => {
                        let i = i as usize;
                        let node = &self.flat.module.nodes[i];
                        if self.is_identity(i) {
                            let out = node.out;
                            self.gates.skip_node[i] = true;
                            self.add(out, NetSrc::Alias(n));
                        } else if latch_ignored(rules)
                            && matches!(node.op, Op::And)
                            && node.args.len() == 2
                            && self.flat.width(node.out) == 1
                        {
                            let other = if node.args[0] == n {
                                node.args[1]
                            } else {
                                node.args[0]
                            };
                            if !self.latch_of_q.contains_key(&other)
                                && !self.gates.nets.contains_key(&other)
                            {
                                let out = node.out;
                                self.gates.skip_node[i] = true;
                                self.add(out, NetSrc::Bare { src: n, other });
                            }
                        }
                    }
                    Read::GateClk(g) => {
                        let gclk = self.flat.module.clock_gates[g as usize].gclk;
                        self.add(
                            gclk,
                            NetSrc::Gate {
                                src: n,
                                gate: g as usize,
                            },
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    /// The inverse of a clock net that only clocks registers and enables latches is the net
    /// itself on the other edge or level: a register on `not c` is the register on the other
    /// edge of `c`, and a latch enabled by `not c` at a high level is the latch enabled by `c`
    /// at a low level. The word IR writes a falling edge and a clock gate latch this way. The
    /// `not` node is dropped. Returns whether anything changed.
    fn normalise(&mut self) -> bool {
        let mut work: Vec<(usize, SigId, Vec<Read>)> = Vec::new();
        for &n in self.gates.nets.keys() {
            for (_, r) in self.reads_of(n) {
                let Read::Node(i) = *r else { continue };
                let i = i as usize;
                let node = &self.flat.module.nodes[i];
                if self.gates.skip_node[i]
                    || !matches!(node.op, Op::Not)
                    || self.flat.width(node.out) != 1
                {
                    continue;
                }
                let users: Vec<Read> = self.reads_of(node.out).iter().map(|(_, r)| *r).collect();
                if !users.is_empty()
                    && users
                        .iter()
                        .all(|r| matches!(r, Read::RegClk(_) | Read::LatchEn(_)))
                {
                    work.push((i, n, users));
                }
            }
        }
        if work.is_empty() {
            return false;
        }
        for (i, n, users) in work {
            self.gates.skip_node[i] = true;
            for r in users {
                match r {
                    Read::RegClk(k) => {
                        let reg = &mut self.flat.module.regs[k as usize];
                        reg.clk = n;
                        reg.edge = flip(reg.edge);
                    }
                    Read::LatchEn(k) => {
                        let l = &mut self.flat.module.latches[k as usize];
                        l.en = n;
                        l.en_level = match l.en_level {
                            Level::High => Level::Low,
                            Level::Low => Level::High,
                        };
                    }
                    _ => {}
                }
            }
        }
        self.reads = build_reads(self.flat);
        true
    }

    /// Tries to recognise latch `l` as the latch of a standard gate. The output of the latch may
    /// pass identity copies (a one-bit concatenation, as the mapping of a variable writes) before
    /// the `and`; the copies are dropped with the gate.
    fn try_latch(&mut self, l: usize, rules: &Rules) -> bool {
        let lt = &self.flat.module.latches[l];
        let (q, en) = (lt.q, lt.en);
        let Some(&c) = self.canon.get(&en) else {
            return false;
        };
        let mut readers: Vec<(SigId, Read)> = Vec::new();
        let mut copies: Vec<usize> = Vec::new();
        let mut work = vec![q];
        while let Some(s) = work.pop() {
            for &(_, r) in self.reads_of(s) {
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
                Op::And => true,
                Op::LogOr if or_is_a_gate(rules) => true,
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
            if other == from || self.canon.get(&other) != Some(&c) {
                return false;
            }
            ands.push((i as usize, other, node.out));
        }
        for i in copies {
            self.gates.skip_node[i] = true;
        }
        for (i, other, out) in ands {
            self.gates.skip_node[i] = true;
            self.add(
                out,
                NetSrc::Latch {
                    src: other,
                    latch: l,
                },
            );
        }
        true
    }
}

/// The table of reads: every use of a signal, sorted by signal. The operands of the merge nodes
/// that stand for an asynchronous reset are not reads: the register reads its reset.
fn build_reads(flat: &Flat) -> Vec<(SigId, Read)> {
    let fm = &flat.module;
    let mut reads: Vec<(SigId, Read)> = Vec::new();
    for (i, n) in fm.nodes.iter().enumerate() {
        if flat.node_kind[i] != NodeKind::Plain {
            continue;
        }
        for a in &n.args {
            reads.push((*a, Read::Node(u(i))));
        }
        if let Op::Tristate { en, d } = n.op {
            reads.push((en, Read::Tri(u(i))));
            reads.push((d, Read::Tri(u(i))));
        }
    }
    for (i, r) in fm.regs.iter().enumerate() {
        reads.push((r.clk, Read::RegClk(u(i))));
        reads.push((r.d, Read::RegData(u(i), 0)));
        if let Some(e) = r.en {
            reads.push((e, Read::RegData(u(i), 1)));
        }
        if let Some((s, _)) = &r.sync_rst {
            reads.push((*s, Read::RegData(u(i), 2)));
        }
        if let Some((s, _, _)) = &r.async_rst {
            reads.push((*s, Read::RegData(u(i), 3)));
        }
    }
    for (i, l) in fm.latches.iter().enumerate() {
        reads.push((l.en, Read::LatchEn(u(i))));
        reads.push((l.d, Read::LatchD(u(i))));
    }
    for (i, g) in fm.clock_gates.iter().enumerate() {
        reads.push((g.clk, Read::GateClk(u(i))));
        reads.push((g.en, Read::GateData(u(i), 0)));
        reads.push((g.te, Read::GateData(u(i), 1)));
    }
    for (i, c) in flat.cell_in.iter().enumerate() {
        reads.push((c.3, Read::Cell(u(i))));
    }
    for (i, c) in flat.cell_clock.iter().enumerate() {
        reads.push((c.3, Read::CellClock(u(i))));
    }
    for (i, o) in flat.outputs.iter().enumerate() {
        reads.push((o.1, Read::Out(u(i))));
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

/// The input port of the top that `s` comes from through identity copies and clock gates.
fn port_behind<'a>(
    flat: &'a Flat,
    driver: &HashMap<SigId, usize>,
    mut s: SigId,
) -> Option<&'a str> {
    let fm = &flat.module;
    // A chain is no longer than the design, and a cycle ends here too.
    for _ in 0..=fm.sigs.len() {
        if let Some((name, _)) = flat.inputs.iter().find(|i| i.1 == s) {
            return Some(name);
        }
        s = if let Some(g) = fm.clock_gates.iter().find(|g| g.gclk == s) {
            g.clk
        } else {
            let n = &fm.nodes[*driver.get(&s)?];
            let copies = match n.op {
                Op::Concat | Op::Repl(1) | Op::Ext { width: 1, .. } | Op::Not => n.args.len() == 1,
                Op::Slice { lo: 0, width: 1 } => flat.width(n.args[0]) == 1,
                _ => false,
            };
            if !copies {
                return None;
            }
            n.args[0]
        };
    }
    None
}

/// Traces the clock nets from `roots` and reports every violation of the clock rules.
pub(crate) fn trace(
    flat: &mut Flat,
    model: &Model,
    roots: &[Root],
    rules: &Rules,
) -> Result<Gates, Vec<Diagnostic>> {
    let reads = build_reads(flat);

    let latch_of_q: HashMap<SigId, usize> = flat
        .module
        .latches
        .iter()
        .enumerate()
        .map(|(i, l)| (l.q, i))
        .collect();
    let node_count = flat.module.nodes.len();
    let mut t = Tracer {
        flat,
        reads,
        latch_of_q,
        gates: Gates {
            nets: BTreeMap::new(),
            order: Vec::new(),
            skip_node: vec![false; node_count],
            from: BTreeMap::new(),
        },
        canon: HashMap::new(),
        queue: VecDeque::new(),
    };
    for (r, k) in roots.iter().zip(0..) {
        t.add_root(r.sig, k);
    }
    t.drain(rules);
    let mut recognised: HashSet<usize> = HashSet::new();
    loop {
        let mut progress = t.normalise();
        t.drain(rules);
        let latches = t.flat.module.latches.clone();
        for (l, lt) in latches.iter().enumerate() {
            let rises = |f: &(usize, bool)| roots[f.0].pos;
            if recognised.contains(&l)
                || lt.en_level != Level::Low
                || !t.gates.from.get(&lt.en).is_some_and(rises)
            {
                continue;
            }
            if t.try_latch(l, rules) {
                recognised.insert(l);
                progress = true;
            }
        }
        t.drain(rules);
        if !progress {
            break;
        }
    }
    let flat: &Flat = t.flat;
    let fm = &flat.module;

    let mut diags = Vec::new();
    // Latches that are not the latch of a standard gate.
    for l in 0..fm.latches.len() {
        if !recognised.contains(&l) {
            diags.push(Diagnostic::new(
                EQV0314,
                format!(
                    "{} is not in the standard clock gate form (transparent while the clock \
                     is low, positive edge, output read only by an `and` with that clock); it \
                     is a latch of module `{}`",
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
    let mut derived: HashSet<SigId> = HashSet::new();
    let mut work: Vec<SigId> = t.gates.nets.keys().copied().collect();
    while let Some(s) = work.pop() {
        for (_, r) in t.reads_of(s).to_vec() {
            if let Read::Node(i) = r {
                let n = &fm.nodes[i as usize];
                if !t.gates.skip_node[i as usize] && derived.insert(n.out) {
                    work.push(n.out);
                }
            }
        }
    }

    let nets: Vec<SigId> = t.gates.nets.keys().copied().collect();
    for n in nets {
        for (_, r) in t.reads_of(n).to_vec() {
            let what = match r {
                Read::Node(i) => {
                    let i = i as usize;
                    if t.gates.skip_node[i] {
                        continue;
                    }
                    if feeds.contains(&fm.nodes[i].out) {
                        diags.push(Diagnostic::new(
                            EQV0318,
                            format!(
                                "{} reads the clock net (sig {}) and its result reaches a \
                                 clock input; only identity copies and standard clock gates \
                                 may carry a clock",
                                flat.node_label(i),
                                n.0
                            ),
                        ));
                        continue;
                    }
                    flat.node_label(i)
                }
                Read::Tri(i) => flat.node_label(i as usize),
                Read::RegClk(i) => {
                    let r = &fm.regs[i as usize];
                    let (root, gated) = t.gates.from[&n];
                    if !roots[root].has(r.edge) {
                        diags.push(Diagnostic::new(
                            EQV0317,
                            format!(
                                "{} is clocked on the {:?} edge, but the run uses the {:?} edge",
                                flat.reg_label(i as usize),
                                r.edge,
                                flip(r.edge)
                            ),
                        ));
                    } else if gated && r.edge == Edge::Neg {
                        diags.push(Diagnostic::new(
                            EQV0364,
                            format!(
                                "{} is clocked on the falling edge of a gated clock (sig {})",
                                flat.reg_label(i as usize),
                                n.0
                            ),
                        ));
                    }
                    continue;
                }
                Read::RegData(i, k) => {
                    let role = ["data", "enable", "synchronous reset", "asynchronous reset"]
                        [usize::from(k.min(3))];
                    format!("the {role} of {}", flat.reg_label(i as usize))
                }
                // A latch that is not a gate latch is reported as EQV0314.
                Read::LatchEn(_) | Read::GateClk(_) => continue,
                Read::LatchD(i) => format!("the data of {}", flat.latch_label(i as usize)),
                Read::Cell(i) => {
                    let (path, inst, port, _) = &flat.cell_in[i as usize];
                    format!(
                        "input `{port}` of library cell instance `{}{}`",
                        flat.paths[*path as usize],
                        inst.as_flat()
                    )
                }
                Read::CellClock(i) => {
                    let mut at = n;
                    while let Some(NetSrc::Alias(src)) = t.gates.nets.get(&at) {
                        at = *src;
                    }
                    if matches!(t.gates.nets.get(&at), Some(NetSrc::Root)) {
                        continue;
                    }
                    let (path, inst, port, _) = &flat.cell_clock[i as usize];
                    diags.push(Diagnostic::new(
                        EQV0348,
                        format!(
                            "the clock pin `{port}` of library cell instance `{}{}` is on \
                             a gated clock (sig {}); it needs the clock of the run itself",
                            flat.paths[*path as usize],
                            inst.as_flat(),
                            n.0
                        ),
                    ));
                    continue;
                }
                Read::GateData(i, k) => format!(
                    "the {} of {}",
                    if k == 0 { "enable" } else { "test enable" },
                    flat.gate_label(i as usize)
                ),
                Read::Out(i) => format!("output port `{}`", flat.outputs[i as usize].0),
            };
            diags.push(Diagnostic::new(
                EQV0316,
                format!("the clock net (sig {}) is read as data by {what}", n.0),
            ));
        }
    }
    // Registers and gates on something that is not a clock net of this run.
    let unknown = |s: &SigId| !t.gates.nets.contains_key(s) && !derived.contains(s);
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
            text.push_str(port);
            text.push_str("` that clocks it");
        } else {
            text.push_str(": no input port clocks it, but a register, logic or a constant does");
        }
        if more > 0 {
            text = format!("{text}; {more} more registers and clock gates are on this net");
        }
        diags.push(Diagnostic::new(EQV0317, text));
    }
    for (path, inst, port, sig) in &flat.cell_clock {
        if !t.gates.nets.contains_key(sig) && !derived.contains(sig) {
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
    if diags.is_empty() {
        Ok(t.gates)
    } else {
        Err(diags)
    }
}
