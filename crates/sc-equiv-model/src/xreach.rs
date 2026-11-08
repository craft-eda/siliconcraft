//! Structural x reachability of a hierarchical model: which signals an x source can reach,
//! through nodes, registers, latches, clock gates and instance ports.
//!
//! A bit that no source reaches is free of x in every step of the dual encoding: every op but
//! the sources gives a defined result for defined operands (the four-state tables, and the
//! property that an x rail is structurally 0 when the x rails it reads are), a register without
//! an x initial value starts with its x rail 0 (the free start of the semantics page), and the
//! step relation moves an x only along the edges below. By induction over the steps, and over a
//! topological order of the combinational graph inside a step, an unreached bit is never x.
//!
//! Two runs share the code, selected by [`Sources`]. [`Sources::All`] is the run above: every
//! source of the model's x rails. [`Sources::Unmodelled`] is the run for the sources whose x
//! the model does not carry; it is described after the edges.
//!
//! Sources of [`Sources::All`]: the x and z bits of a constant; every bit of an undriven net, a
//! division or remainder whose divisor is not a two-valued nonzero constant, a dynamic slice
//! whose index may fall outside the value, a free value, a three-state driver or resolution,
//! and a signal that nothing drives; the x and z bits of the initial value of a register, and
//! every bit of a register whose synchronous reset value has an x or z bit. Fail closed: a
//! connection or port that the instance and its callee do not pair is a source too (`verify`
//! refuses it with `EQV0308`). The outputs of library cell instances and black boxes are no
//! source: they are two-valued by rule, free 0 or 1 like the top inputs (the miter gives gold
//! the shared defined value).
//!
//! Edges: bit by bit through concatenation, replication, slices and extension and the data of
//! a conditional or select; every result bit for any other op with a reached operand bit, and
//! for a conditional or select with a reached selector bit or a reached label bit that no
//! wildcard covers. `TwoState` stops [`Sources::All`] (its x rail is structurally 0) and is an
//! edge to every result bit in [`Sources::Unmodelled`]. A register output bit from its data bit, and every bit
//! from its clock, enable, synchronous reset, asynchronous reset or asynchronous reset value
//! (an x clock edge, from a gate enable through a latch or a clock gate, merges hold and next);
//! a latch output from its data and enable; a gated clock from the clock, enable and test
//! enable; an instance output from the callee's summary.
//!
//! [`Sources::Unmodelled`] has only the sources whose real x the model does not carry, because
//! the miter reads a defined value for them: `Op::Free`, `Op::Tristate`, `Op::Resolve`, and the
//! fail-closed ones (a connection or port that is not paired, an input an instance leaves
//! unbound, the inputs of a module nothing instantiates). They stay filtered as caution until
//! their blasting is shown exact in the dual encoding. `Op::Undriven`, the x and z constants,
//! the out-of-range reads, the divisions, the nets nothing drives and the x initial and reset
//! values are modelled: they are no source of this run. `TwoState` is an edge here: a real x
//! that a local rule turns into 0 is a value the model does not compute, so a modelled source
//! downstream of the conversion can fire in reality and not in the model. An obligation that
//! this run reaches is refused at mapping; one that only [`Sources::All`] reaches is proved
//! by the search.
//!
//! Hierarchy: each module is analysed once, children first, into a summary of each output
//! port: the bits its own sources reach (through its children too) and the input ports that
//! reach it (by port, not by bit). The analysis of a module labels every signal with the input
//! ports that reach it, so an output connection of an instance takes the labels and sources of
//! the connections of the callee inputs its summary names: each instance is exact to the
//! summary, and two instances of one callee do not mix. Then one pass from the top, parents
//! first, marks the input ports that are reached in some instance (a top input is never: the
//! top inputs are defined). A signal of a module may be x when its own sources reach it, or a
//! label of it is such an input port (the union over the instances of the module).
//!
//! Combinational cycles: the reach is the least set closed under the edges, so a cycle no
//! source enters stays unreached. That is right for every cycle the model accepts: a word cycle
//! that `verify` accepts is acyclic at the bit level, and every word edge here
//! over-approximates its bit edges; a real loop is refused by `verify` (`EQV0303`).
//!
//! Cost: a bit or a label only goes from unreached to reached, and only the new bits and
//! labels are passed on, so the analysis of a module costs `O(sum over signals of (width +
//! labels) x readers)`, plus one reader index of `O(nodes + regs + latches + gates +
//! connections)`. Labels are bit sets of the input ports of the module. The modules of one
//! level of the hierarchy (the longest path to a leaf) run in parallel on `threads` threads;
//! the pass from the top is serial and costs `O(connections x (log connections + input ports
//! / 64))` per module body, small next to the analysis. The top carries no labels. Memory: one flag per signal bit and one label set per
//! signal of every module, held until the end.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::ir::{Base, Bit4, Dir, InstTarget, Model, Module, ModuleId, Op, SigId, XObligation};

mod explain;

pub use explain::{XPath, XStep};

/// A set of input ports of one module, as bits.
type Labels = Vec<u64>;

/// The states of the signals of a module and its summary.
type Analysed = (Vec<SigState>, Summary);

/// The sources a run of the reach starts from (see the module documentation).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sources {
    /// Every source of the model's x rails; `TwoState` stops the reach.
    All,
    /// Only the sources the model does not carry; `TwoState` is an edge.
    Unmodelled,
}

fn set_bit(l: &mut Labels, i: usize) -> bool {
    let (w, b) = (i / 64, i % 64);
    if l.len() <= w {
        l.resize(w + 1, 0);
    }
    let old = l[w];
    l[w] |= 1 << b;
    old != l[w]
}

fn meets(a: &Labels, b: &Labels) -> bool {
    a.iter().zip(b).any(|(x, y)| x & y != 0)
}

/// The summary of a module: per output port (by index in `ports`), the bits its own sources
/// reach and the input ports (by index among the input ports) that reach it.
#[derive(Clone, Debug, Default)]
struct Summary {
    out: BTreeMap<String, (Vec<bool>, Labels)>,
    /// The index among the input ports, by name.
    inputs: BTreeMap<String, usize>,
}

/// The state of one signal in the analysis of its module.
#[derive(Clone, Debug, Default)]
struct SigState {
    /// The reached bits; empty for none.
    x: Vec<bool>,
    /// The number of reached bits.
    count: u32,
    labels: Labels,
}

/// The result of the analysis of one module.
#[derive(Debug, Default)]
struct ModReach {
    sigs: Vec<SigState>,
}

/// The x reachability of a model (see the module documentation).
#[derive(Debug)]
pub struct XReach {
    mods: Vec<ModReach>,
    /// By module: the input ports (by index among the input ports) that some instance reaches.
    reached_inputs: Vec<Labels>,
    /// By module: its summary, for [`XReach::explain`].
    sums: Vec<Option<Summary>>,
    /// The run.
    sources: Sources,
}

impl XReach {
    /// Whether an x source can reach some bit of `sig` of module `m` in some instance of `m`.
    /// A signal or module the model does not have counts as reached.
    #[must_use]
    pub fn may_be_x(&self, m: ModuleId, sig: SigId) -> bool {
        let (Some(mr), Some(r)) = (self.mods.get(m.index()), self.reached_inputs.get(m.index()))
        else {
            return true;
        };
        match mr.sigs.get(sig.index()) {
            Some(s) => s.count > 0 || meets(&s.labels, r),
            None => true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Reader {
    /// A node and the position of the operand.
    Node(usize, usize),
    RegD(usize),
    RegCtl(usize),
    Latch(usize),
    Gate(usize),
    /// An input connection: instance, connection.
    InstIn(usize, usize),
}

/// Whether node `n` of `m` is a source of every bit of its result in the run `sources` (a
/// constant is a source of its x and z bits only, of [`Sources::All`] only).
fn is_source(module: &Module, producer: &[u32], node: &crate::ir::Node, sources: Sources) -> bool {
    let (m, n) = (module, node);
    let all = sources == Sources::All;
    match &n.op {
        Op::Free | Op::Tristate { .. } | Op::Resolve => true,
        Op::Undriven => all,
        _ if !all => false,
        Op::Div { .. } | Op::Mod { .. } => {
            // Defined for a divisor that is a two-valued nonzero constant (11.4.3, p. 275).
            let divisor = n
                .args
                .get(1)
                .and_then(|d| producer.get(d.index()))
                .and_then(|&p| m.nodes.get(p as usize));
            !matches!(divisor.map(|d| &d.op), Some(Op::Const(b))
                if b.is_two_valued() && b.bits().contains(&Bit4::One))
        }
        Op::DynSlice { width, base } => {
            let (Some(value), Some(index)) = (n.args.first(), n.args.get(1)) else {
                return true;
            };
            let vw = u64::from(m.sigs.get(value.index()).map_or(0, |s| s.width));
            let iw = m.sigs.get(index.index()).map_or(64, |s| s.width);
            let max = if iw >= 63 {
                u64::MAX >> 1
            } else {
                (1u64 << iw) - 1
            };
            let read = u64::from(*width);
            match base {
                Base::Up => max.saturating_add(read) > vw,
                Base::Down => read > 1 || max >= vw,
            }
        }
        _ => false,
    }
}

/// The readers of each signal of `m`.
fn readers(m: &Module) -> Vec<Vec<Reader>> {
    let mut readers: Vec<Vec<Reader>> = vec![Vec::new(); m.sigs.len()];
    let mut push = |s: SigId, r: Reader| {
        if let Some(v) = readers.get_mut(s.index()) {
            v.push(r);
        }
    };
    for (i, n) in m.nodes.iter().enumerate() {
        for (k, a) in n.args.iter().enumerate() {
            push(*a, Reader::Node(i, k));
        }
    }
    for (i, r) in m.regs.iter().enumerate() {
        push(r.d, Reader::RegD(i));
        push(r.clk, Reader::RegCtl(i));
        if let Some(e) = r.en {
            push(e, Reader::RegCtl(i));
        }
        if let Some((s, _)) = &r.sync_rst {
            push(*s, Reader::RegCtl(i));
        }
        if let Some((s, _, v)) = &r.async_rst {
            push(*s, Reader::RegCtl(i));
            push(*v, Reader::RegCtl(i));
        }
    }
    for (i, l) in m.latches.iter().enumerate() {
        push(l.d, Reader::Latch(i));
        push(l.en, Reader::Latch(i));
    }
    for (i, g) in m.clock_gates.iter().enumerate() {
        push(g.clk, Reader::Gate(i));
        push(g.en, Reader::Gate(i));
        push(g.te, Reader::Gate(i));
    }
    for (i, inst) in m.insts.iter().enumerate() {
        for (k, c) in inst.conns.iter().enumerate() {
            if c.dir == Dir::In {
                push(c.sig, Reader::InstIn(i, k));
            }
        }
    }
    readers
}

/// The analysis of one module, given the summaries of its callees.
struct Analysis<'m> {
    m: &'m Module,
    /// Whether `m` is the top module.
    top: bool,
    sources: Sources,
    sums: &'m [Option<Summary>],
    sigs: Vec<SigState>,
    pend_x: Vec<Vec<u32>>,
    pend_l: Vec<Labels>,
    queued: Vec<bool>,
    work: Vec<SigId>,
    concat_off: BTreeMap<usize, Vec<u32>>,
}

impl Analysis<'_> {
    fn width(&self, s: SigId) -> u32 {
        self.m.sigs.get(s.index()).map_or(0, |x| x.width)
    }

    fn queue(&mut self, s: SigId) {
        if let Some(q) = self.queued.get_mut(s.index())
            && !*q
        {
            *q = true;
            self.work.push(s);
        }
    }

    fn add_bit(&mut self, s: SigId, b: u32) {
        let w = self.width(s);
        let Some(st) = self.sigs.get_mut(s.index()) else {
            return;
        };
        if b >= w {
            return;
        }
        if st.x.is_empty() {
            st.x = vec![false; w as usize];
        }
        if !st.x[b as usize] {
            st.x[b as usize] = true;
            st.count += 1;
            self.pend_x[s.index()].push(b);
            self.queue(s);
        }
    }

    fn add_all(&mut self, s: SigId) {
        let w = self.width(s);
        if self.sigs.get(s.index()).is_none_or(|st| st.count >= w) {
            return;
        }
        for b in 0..w {
            self.add_bit(s, b);
        }
    }

    fn full(&self, s: SigId) -> bool {
        self.sigs
            .get(s.index())
            .is_none_or(|st| st.count >= self.width(s))
    }

    fn add_labels(&mut self, s: SigId, l: &Labels) {
        let Some(st) = self.sigs.get_mut(s.index()) else {
            return;
        };
        let mut changed = false;
        for (w, bits) in l.iter().enumerate() {
            if *bits == 0 {
                continue;
            }
            if st.labels.len() <= w {
                st.labels.resize(w + 1, 0);
            }
            let new = bits & !st.labels[w];
            if new != 0 {
                st.labels[w] |= new;
                let p = &mut self.pend_l[s.index()];
                if p.len() <= w {
                    p.resize(w + 1, 0);
                }
                p[w] |= new;
                changed = true;
            }
        }
        if changed {
            self.queue(s);
        }
    }

    fn concat_offset(&mut self, i: usize, k: usize) -> u32 {
        let m = self.m;
        let offs = self.concat_off.entry(i).or_insert_with(|| {
            let args = &m.nodes[i].args;
            let mut offs = vec![0u32; args.len()];
            let mut at = 0u32;
            for (j, a) in args.iter().enumerate().rev() {
                offs[j] = at;
                at = at.saturating_add(m.sigs.get(a.index()).map_or(0, |s| s.width));
            }
            offs
        });
        offs.get(k).copied().unwrap_or(0)
    }

    /// Passes the new bits `dx` and labels `dl` of operand `k` of node `i` on.
    fn node(&mut self, i: usize, k: usize, dx: &[u32], dl: &Labels) {
        let m = self.m;
        let n = &m.nodes[i];
        let out = n.out;
        if matches!(n.op, Op::Const(_))
            || (self.sources == Sources::All && matches!(n.op, Op::TwoState))
        {
            return;
        }
        if dl.iter().any(|w| *w != 0) {
            self.add_labels(out, dl);
        }
        if dx.is_empty() || self.full(out) {
            return;
        }
        let arg_w = n.args.get(k).map_or(0, |a| self.width(*a));
        let out_w = self.width(out);
        match &n.op {
            Op::Concat => {
                let off = self.concat_offset(i, k);
                for b in dx {
                    self.add_bit(out, off + b);
                }
            }
            Op::Repl(times) => {
                for r in 0..*times {
                    for b in dx {
                        self.add_bit(out, r.saturating_mul(arg_w).saturating_add(*b));
                    }
                }
            }
            Op::Slice { lo, width } => {
                for b in dx {
                    if *b >= *lo && u64::from(*b) < u64::from(*lo) + u64::from(*width) {
                        self.add_bit(out, b - lo);
                    }
                }
            }
            Op::Ext { signed, .. } => {
                for b in dx {
                    self.add_bit(out, *b);
                    if *signed && *b + 1 == arg_w {
                        for e in arg_w..out_w {
                            self.add_bit(out, e);
                        }
                    }
                }
            }
            Op::Mux { .. } => {
                if k == 0 {
                    self.add_all(out);
                } else {
                    for b in dx {
                        self.add_bit(out, *b);
                    }
                }
            }
            Op::Select { wild, .. } => {
                let last = n.args.len().saturating_sub(1);
                let is_label = k % 2 == 1 && k < last;
                if k == 0 {
                    self.add_all(out);
                } else if is_label {
                    let mask = wild.get(k / 2);
                    if dx
                        .iter()
                        .any(|b| mask.is_none_or(|mm| mm.get(*b as usize) != Some(&true)))
                    {
                        self.add_all(out);
                    }
                } else {
                    for b in dx {
                        self.add_bit(out, *b);
                    }
                }
            }
            _ => self.add_all(out),
        }
    }

    fn reg(&mut self, i: usize, data: bool, dx: &[u32], dl: &Labels) {
        let q = self.m.regs[i].q;
        if dl.iter().any(|w| *w != 0) {
            self.add_labels(q, dl);
        }
        if dx.is_empty() {
            return;
        }
        if data {
            for b in dx {
                self.add_bit(q, *b);
            }
        } else {
            self.add_all(q);
        }
    }

    fn whole(&mut self, out: SigId, dx: &[u32], dl: &Labels) {
        if dl.iter().any(|w| *w != 0) {
            self.add_labels(out, dl);
        }
        if !dx.is_empty() {
            self.add_all(out);
        }
    }

    /// Input connection `k` of instance `i`: the output connections whose summary names its
    /// port.
    fn inst_in(&mut self, i: usize, k: usize, dx: &[u32], dl: &Labels) {
        let inst = &self.m.insts[i];
        let InstTarget::Module(c) = &inst.target else {
            return;
        };
        let Some(Some(sum)) = self.sums.get(c.index()) else {
            return;
        };
        let Some(&j) = sum.inputs.get(&inst.conns[k].port) else {
            return;
        };
        let outs: Vec<SigId> = inst
            .conns
            .iter()
            .filter(|c| c.dir == Dir::Out)
            .filter(|c| {
                sum.out.get(&c.port).is_some_and(|(_, deps)| {
                    deps.get(j / 64).is_some_and(|w| w & (1 << (j % 64)) != 0)
                })
            })
            .map(|c| c.sig)
            .collect();
        for o in outs {
            self.whole(o, dx, dl);
        }
    }

    /// Puts the sources of the module and the labels of its input ports on the work list.
    fn seed(&mut self, inputs: &BTreeMap<String, usize>, producer: &[u32]) {
        let m = self.m;
        let mut driven = vec![false; m.sigs.len()];
        let mut mark = |s: SigId| {
            if let Some(d) = driven.get_mut(s.index()) {
                *d = true;
            }
        };
        for p in m.ports.iter().filter(|p| p.dir == Dir::In) {
            mark(p.sig);
        }
        for n in &m.nodes {
            mark(n.out);
        }
        for r in &m.regs {
            mark(r.q);
        }
        for l in &m.latches {
            mark(l.q);
        }
        for g in &m.clock_gates {
            mark(g.gclk);
        }
        for inst in &m.insts {
            for c in inst.conns.iter().filter(|c| c.dir == Dir::Out) {
                mark(c.sig);
            }
        }
        let all = self.sources == Sources::All;
        for (s, d) in driven.iter().enumerate() {
            if !d && all {
                self.add_all(SigId(u32::try_from(s).unwrap_or(u32::MAX)));
            }
        }
        // The inputs of the top are defined: their labels could never meet a reached input.
        let top = self.top;
        for p in m.ports.iter().filter(|p| p.dir == Dir::In && !top) {
            if let Some(&j) = inputs.get(&p.name.to_string()) {
                let mut l = Labels::new();
                set_bit(&mut l, j);
                self.add_labels(p.sig, &l);
            }
        }
        for n in &m.nodes {
            if let Op::Const(b) = &n.op {
                for (i, v) in b.bits().iter().enumerate() {
                    if all && matches!(v, Bit4::X | Bit4::Z) {
                        self.add_bit(n.out, u32::try_from(i).unwrap_or(u32::MAX));
                    }
                }
            } else if is_source(m, producer, n, self.sources) {
                self.add_all(n.out);
            }
        }
        for r in m.regs.iter().filter(|_| all) {
            if let Some(init) = &r.init {
                for (i, v) in init.bits().iter().enumerate() {
                    if matches!(v, Bit4::X | Bit4::Z) {
                        self.add_bit(r.q, u32::try_from(i).unwrap_or(u32::MAX));
                    }
                }
            }
            if r.sync_rst.as_ref().is_some_and(|(_, v)| !v.is_two_valued()) {
                self.add_all(r.q);
            }
        }
        self.seed_instances();
    }

    /// The sources at the instances: the bits of each output connection that the summary of
    /// the callee reaches by itself, every bit of an unpaired output connection, and every
    /// output tied to a callee input the instance leaves unbound. The outputs of a library cell
    /// are no source.
    fn seed_instances(&mut self) {
        let m = self.m;
        let sums = self.sums;
        for inst in &m.insts {
            let sum = match &inst.target {
                InstTarget::Module(c) => sums.get(c.index()).and_then(Option::as_ref),
                // A library cell or black box: its outputs are two-valued by rule.
                InstTarget::Cell(_) => continue,
            };
            for c in inst.conns.iter().filter(|c| c.dir == Dir::Out) {
                match sum.and_then(|s| s.out.get(&c.port)) {
                    Some((bits, _)) => {
                        for (b, x) in bits.iter().enumerate() {
                            if *x {
                                self.add_bit(c.sig, u32::try_from(b).unwrap_or(u32::MAX));
                            }
                        }
                    }
                    // A connection the callee does not pair: fail closed.
                    None => self.add_all(c.sig),
                }
            }
            // A callee input this instance leaves unbound: fail closed, every output the
            // summary ties to it is reached.
            if let Some(sum) = sum {
                for (name, &j) in &sum.inputs {
                    if inst
                        .conns
                        .iter()
                        .any(|c| c.dir == Dir::In && c.port == *name)
                    {
                        continue;
                    }
                    let outs: Vec<SigId> = inst
                        .conns
                        .iter()
                        .filter(|c| c.dir == Dir::Out)
                        .filter(|c| {
                            sum.out.get(&c.port).is_some_and(|(_, deps)| {
                                deps.get(j / 64).is_some_and(|w| w & (1 << (j % 64)) != 0)
                            })
                        })
                        .map(|c| c.sig)
                        .collect();
                    for o in outs {
                        self.add_all(o);
                    }
                }
            }
        }
    }

    fn run(mut self, inputs: &BTreeMap<String, usize>) -> (Vec<SigState>, Summary) {
        let m = self.m;
        let mut producer = vec![u32::MAX; m.sigs.len()];
        for (i, n) in m.nodes.iter().enumerate() {
            if let Some(p) = producer.get_mut(n.out.index()) {
                *p = u32::try_from(i).unwrap_or(u32::MAX);
            }
        }
        let readers = readers(m);
        self.seed(inputs, &producer);
        // The fixed point.
        while let Some(s) = self.work.pop() {
            let si = s.index();
            self.queued[si] = false;
            let dx = std::mem::take(&mut self.pend_x[si]);
            let dl = std::mem::take(&mut self.pend_l[si]);
            for r in &readers[si] {
                match *r {
                    Reader::Node(i, k) => self.node(i, k, &dx, &dl),
                    Reader::RegD(i) => self.reg(i, true, &dx, &dl),
                    Reader::RegCtl(i) => self.reg(i, false, &dx, &dl),
                    Reader::Latch(i) => {
                        let q = m.latches[i].q;
                        self.whole(q, &dx, &dl);
                    }
                    Reader::Gate(i) => {
                        let g = m.clock_gates[i].gclk;
                        self.whole(g, &dx, &dl);
                    }
                    Reader::InstIn(i, k) => self.inst_in(i, k, &dx, &dl),
                }
            }
        }
        let mut sum = Summary {
            out: BTreeMap::new(),
            inputs: inputs.clone(),
        };
        for p in m.ports.iter().filter(|p| p.dir == Dir::Out) {
            let st = self.sigs.get(p.sig.index()).cloned().unwrap_or_default();
            let mut x = st.x;
            x.resize(self.width(p.sig) as usize, false);
            sum.out.insert(p.name.to_string(), (x, st.labels));
        }
        (self.sigs, sum)
    }
}

/// The level of each module: the longest path to a leaf. A module on a cycle of instances,
/// which `verify` refuses with `EQV0305`, gets none: it is not analysed, and so reached.
fn levels(model: &Model) -> Vec<Option<usize>> {
    let count = model.modules.len();
    let children = |m: &Module| -> Vec<usize> {
        m.insts
            .iter()
            .filter_map(|i| match &i.target {
                InstTarget::Module(c) if c.index() < count => Some(c.index()),
                _ => None,
            })
            .collect()
    };
    let mut level: Vec<Option<usize>> = vec![None; count];
    let mut changed = true;
    let mut rounds = 0;
    while changed && rounds <= count {
        changed = false;
        rounds += 1;
        for (i, m) in model.modules.iter().enumerate() {
            if level[i].is_some() {
                continue;
            }
            let cs = children(m);
            if cs.iter().all(|c| level[*c].is_some()) {
                level[i] = Some(
                    cs.iter()
                        .filter_map(|c| level[*c])
                        .max()
                        .map_or(0, |l| l + 1),
                );
                changed = true;
            }
        }
    }
    level
}

/// The input ports of each module that some instance reaches, from the top, parents first.
fn reached_inputs(
    model: &Model,
    level: &[Option<usize>],
    states: &[Option<Vec<SigState>>],
    inputs: &[BTreeMap<String, usize>],
) -> Vec<Labels> {
    let n = model.modules.len();
    let mut reached: Vec<Labels> = vec![Labels::new(); n];
    // A module that nothing instantiates and that is not the top: its inputs are unknown, so
    // fail closed.
    let mut instantiated = vec![false; n];
    for m in &model.modules {
        for inst in &m.insts {
            if let InstTarget::Module(c) = &inst.target
                && let Some(f) = instantiated.get_mut(c.index())
            {
                *f = true;
            }
        }
    }
    for (i, ins) in inputs.iter().enumerate() {
        if i != model.top.index() && !instantiated[i] {
            for &j in ins.values() {
                set_bit(&mut reached[i], j);
            }
        }
    }
    let mut order: Vec<usize> = (0..n).filter(|i| level[*i].is_some()).collect();
    order.sort_by_key(|i| std::cmp::Reverse(level[*i]));
    for &p in &order {
        let Some(st) = &states[p] else {
            continue;
        };
        let rp = reached[p].clone();
        for inst in &model.modules[p].insts {
            let InstTarget::Module(c) = &inst.target else {
                continue;
            };
            let c = c.index();
            if c >= n {
                continue;
            }
            let bound: BTreeMap<&str, SigId> = inst
                .conns
                .iter()
                .filter(|k| k.dir == Dir::In)
                .map(|k| (k.port.as_str(), k.sig))
                .collect();
            for (name, &j) in &inputs[c] {
                let conn = bound.get(name.as_str());
                let hit = match conn.and_then(|k| st.get(k.index())) {
                    Some(s) => s.count > 0 || meets(&s.labels, &rp),
                    // An input the instance leaves unbound: fail closed.
                    None => true,
                };
                if hit {
                    set_bit(&mut reached[c], j);
                }
            }
        }
    }
    reached
}

/// The x reachability of `model` (see the module documentation), with the modules of one
/// level of the hierarchy analysed on up to `threads` threads. The result does not depend on
/// `threads`.
#[must_use]
pub fn reach(model: &Model, threads: usize) -> XReach {
    reach_with(model, threads, Sources::All)
}

/// As [`reach`], from the sources `sources`.
#[must_use]
pub fn reach_with(model: &Model, threads: usize, sources: Sources) -> XReach {
    let count = model.modules.len();
    let level = levels(model);
    let inputs: Vec<BTreeMap<String, usize>> = model
        .modules
        .iter()
        .map(|m| {
            m.ports
                .iter()
                .filter(|p| p.dir == Dir::In)
                .enumerate()
                .map(|(j, p)| (p.name.to_string(), j))
                .collect()
        })
        .collect();
    let mut sums: Vec<Option<Summary>> = vec![None; count];
    let mut states: Vec<Option<Vec<SigState>>> = (0..count).map(|_| None).collect();
    let top_level = level.iter().flatten().max().copied().unwrap_or(0);
    for lv in 0..=top_level {
        let todo: Vec<usize> = (0..count).filter(|i| level[*i] == Some(lv)).collect();
        let slots: Vec<Mutex<Option<Analysed>>> = todo.iter().map(|_| Mutex::new(None)).collect();
        let next = AtomicUsize::new(0);
        let work = |sums: &[Option<Summary>]| loop {
            let slot = next.fetch_add(1, Ordering::Relaxed);
            let Some(&mi) = todo.get(slot) else {
                return;
            };
            let module = &model.modules[mi];
            let a = Analysis {
                m: module,
                top: mi == model.top.index(),
                sources,
                sums,
                sigs: vec![SigState::default(); module.sigs.len()],
                pend_x: vec![Vec::new(); module.sigs.len()],
                pend_l: vec![Labels::new(); module.sigs.len()],
                queued: vec![false; module.sigs.len()],
                work: Vec::new(),
                concat_off: BTreeMap::new(),
            };
            let r = a.run(&inputs[mi]);
            if let Ok(mut held) = slots[slot].lock() {
                *held = Some(r);
            }
        };
        let used = threads.max(1).min(todo.len().max(1));
        if used == 1 {
            work(&sums);
        } else {
            let sums_ref = &sums;
            #[allow(
                clippy::disallowed_methods,
                reason = "each module goes to its own slot, so the result does not depend on \
                          the thread count or the order in which threads finish; sc_kernel \
                          is out of reach of this closed crate"
            )]
            std::thread::scope(|scope| {
                for _ in 0..used {
                    scope.spawn(|| work(sums_ref));
                }
            });
        }
        for (at, slot) in slots.into_iter().enumerate() {
            if let Some((st, sum)) = slot.into_inner().ok().flatten() {
                states[todo[at]] = Some(st);
                sums[todo[at]] = Some(sum);
            }
        }
    }
    let reached = reached_inputs(model, &level, &states, &inputs);
    XReach {
        mods: states
            .into_iter()
            .map(|s| match s {
                Some(sigs) => ModReach { sigs },
                None => ModReach::default(),
            })
            .collect(),
        reached_inputs: reached,
        sums,
        sources,
    }
}

/// Sorts the `obligations` of a mapper that the local rule could not clear. One that
/// [`Sources::All`] does not reach is cleared (x is never there) and dropped. One that
/// [`Sources::Unmodelled`] reaches is refused with its own diagnostic, the source and one path:
/// the model does not carry that x, so the search cannot prove it. The rest are returned for
/// `Model::x_obligations`, without a second obligation for a signal (the first diagnostic
/// stays). The second run happens only when an obligation is left after the first.
///
/// # Errors
///
/// The refusals, in the order of the obligations.
pub fn discharge(
    model: &Model,
    obligations: Vec<XObligation>,
    threads: usize,
) -> Result<Vec<XObligation>, Vec<sc_api::diag::Diagnostic>> {
    if obligations.is_empty() {
        return Ok(obligations);
    }
    let all = reach(model, threads);
    let mut open: Vec<XObligation> = obligations
        .into_iter()
        .filter(|o| all.may_be_x(o.module, o.sig))
        .collect();
    if open.is_empty() {
        return Ok(open);
    }
    let unmodelled = reach_with(model, threads, Sources::Unmodelled);
    let refused = refusals(
        model,
        &unmodelled,
        open.iter()
            .map(|o| (o.module, o.sig, o.refusal.clone(), o.at.as_str())),
    );
    if !refused.is_empty() {
        return Err(refused);
    }
    let mut seen = std::collections::BTreeSet::new();
    open.retain(|o| seen.insert((o.module, o.sig)));
    Ok(open)
}

/// The most refusals whose message names the x source and a path.
pub const EXPLAINED: usize = 64;

/// The refusals of the `obligations` (module, signal, diagnostic) that `reach` reaches, in
/// order, each with the source and one path in its message (the first [`EXPLAINED`] of them;
/// each search costs up to the bits of the modules on its path).
#[must_use]
pub fn refusals<'a>(
    model: &Model,
    reach: &XReach,
    obligations: impl IntoIterator<Item = (ModuleId, SigId, sc_api::diag::Diagnostic, &'a str)>,
) -> Vec<sc_api::diag::Diagnostic> {
    obligations
        .into_iter()
        .filter(|(m, s, _, _)| reach.may_be_x(*m, *s))
        .enumerate()
        .map(|(k, (m, s, mut d, at))| {
            if k < EXPLAINED
                && let Some(path) = reach.explain(model, m, s)
            {
                d.message = format!("{} ({path})", d.message);
            }
            d.message.push_str(at);
            d
        })
        .collect()
}
