//! Makes the wiring of a mapped body small.
//!
//! The statement lowering keeps the current value of a variable as one signal, so a write of a few
//! bits makes slices of the old value and a concatenation of the whole width, and an `if` around it a
//! mux of the whole width. A loop that writes the `n` elements of an array of `w` bits one after the
//! other then holds `O(n * w)` bits, of which `O(w)` are logic: the buffers of a design with 65536
//! bits reach 2^31 bits. Every later pass (the loop check, the flattening, the blaster) pays for
//! them.
//!
//! [`run`] rewrites the finished module once when it is [`LARGE`]:
//!
//! - a `Slice` or `Concat` without a name is a list of parts of other signals, looked through and
//!   written only where something that is no wiring reads it, from the sources of the parts;
//! - a constant is written only where it is read, and only the bits that are read;
//! - a `Mux` or `Select` whose value operands are the same in some bits passes those bits on and
//!   keeps the logic for the others. Where all value operands have the same bit with the same x,
//!   the rule of the model gives that bit, for an x condition too (IEEE 1800-2023 11.4.11, Table
//!   11-20), so the bit is the operand.
//!
//! A node that nothing reads is dropped. No register, latch, clock gate, instance, port or named
//! signal changes, and every signal that one of them reads keeps its id and its value. A bit whose
//! source may carry the drive of a three-state or an undriven net is not passed on: a conditional
//! refuses the first (`EQV0311`) and ends the drive of the second.
//!
//! Cost: the parts of the lists, each made once and dropped with its last reader:
//! `O(writes * parts)` for the writes of one variable, at 12 bytes a part, and none of it grows with
//! the width of a part.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Bit4, Bits4, Dir, Module, Node, Op, Sig, SigId};

use crate::codes::EQV0135;

type R<T> = Result<T, Vec<Diagnostic>>;

/// The bits `[lo, lo + width)` of a signal that is no wiring.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Part {
    sig: SigId,
    lo: u32,
    width: u32,
}

/// What a signal is.
enum What {
    /// An input, a node that is no wiring, or a signal whose node comes later.
    Plain,
    /// Wiring: its parts, the least significant first, until its last reader is done.
    Wiring(Vec<Part>),
    /// A constant that no node of the result holds yet.
    Const(Bits4),
}

/// A conditional is split only when the bits it passes on are at least this many for each piece
/// that is left: below that the copies cost more nodes than they save bits.
const PASSED_PER_PIECE: u32 = 16;

/// The bits of nodes above which a module is rewritten. The blaster keeps 8 bytes for each bit of each
/// instance, so this is 256 MiB for one, and a quarter of the nodes that the loop check takes for the whole
/// design (2^27).
///
/// A smaller module stays as it is, because the pass is not free for the proof: the gates come out the same but
/// in another order, and what the proof engine finds within its budgets depends on the order (issue 1987).
/// With the pass on every module 58 of the 73 outputs of a floating-point unit were undecided against its
/// netlist.
const LARGE: u64 = 1 << 25;

struct Pass {
    /// The signals of the module, new ones at the end.
    sigs: Vec<Sig>,
    what: Vec<What>,
    /// A signal that must have a driver of its own: something at the end of the module or a node
    /// before its own reads it.
    needed: Vec<bool>,
    /// The nodes after the present one that read a signal.
    reads: Vec<u32>,
    /// A signal that surely carries no drive of a three-state or undriven net: a register, or the
    /// result of an operator. An input port and the output of an instance may carry one.
    settled: Vec<bool>,
    slices: BTreeMap<Part, SigId>,
    out: Vec<Node>,
}

/// Rewrites the wiring of `m` (see the module documentation) when it has more than [`LARGE`] bits of nodes.
///
/// # Errors
///
/// `EQV0135` if the signals no longer fit their ids.
pub(crate) fn run(m: &mut Module) -> R<()> {
    if node_bits(m) <= LARGE {
        return Ok(());
    }
    rewrite(m)
}

/// The bits of the results of all nodes.
fn node_bits(m: &Module) -> u64 {
    let width = |n: &Node| m.sigs.get(n.out.index()).map_or(0, |s| u64::from(s.width));
    m.nodes.iter().map(width).sum()
}

fn rewrite(m: &mut Module) -> R<()> {
    let nodes = std::mem::take(&mut m.nodes);
    let count = m.sigs.len();
    let mut needed: Vec<bool> = m.sigs.iter().map(|s| s.name.is_some()).collect();
    for s in readers(m) {
        if let Some(n) = needed.get_mut(s.index()) {
            *n = true;
        }
    }
    let nodes = live(nodes, &needed);
    let mut reads = vec![0u32; count];
    for n in &nodes {
        for s in operands(n) {
            if let Some(r) = reads.get_mut(s.index()) {
                *r = r.saturating_add(1);
            }
        }
    }
    let mut p = Pass {
        sigs: std::mem::take(&mut m.sigs),
        what: (0..count).map(|_| What::Plain).collect(),
        needed,
        reads,
        settled: vec![false; count],
        slices: BTreeMap::new(),
        out: Vec::with_capacity(nodes.len()),
    };
    let stored = m.regs.iter().map(|r| r.q);
    for s in stored.chain(m.latches.iter().map(|l| l.q)) {
        if let Some(b) = p.settled.get_mut(s.index()) {
            *b = true;
        }
    }
    let done = nodes.into_iter().try_for_each(|n| p.node(n));
    m.sigs = p.sigs;
    m.nodes = p.out;
    done
}

/// The nodes of `nodes` that a signal in `needed` reads, directly or through other nodes. The
/// lowering leaves nodes that nothing reads: the value of an expression that it maps to see whether
/// it is a constant, a write that a later one replaces, the values of a path that is not taken.
fn live(nodes: Vec<Node>, needed: &[bool]) -> Vec<Node> {
    let mut driver = vec![u32::MAX; needed.len()];
    for (n, k) in nodes.iter().zip(0..) {
        if let Some(d) = driver.get_mut(n.out.index()) {
            *d = k;
        }
    }
    let mut keep = vec![false; nodes.len()];
    let first = needed.iter().zip(&driver);
    let mut work: Vec<u32> = first.filter_map(|(n, d)| n.then_some(*d)).collect();
    // Two nodes that drive one signal are a fault of the mapping: both stay, for the verifier.
    let doubled = nodes.iter().zip(0..);
    work.extend(doubled.filter_map(|(n, k)| {
        let last = driver.get(n.out.index()).copied().unwrap_or(k);
        (last != k).then_some(k)
    }));
    while let Some(k) = work.pop() {
        let Some(flag) = keep.get_mut(k as usize) else {
            continue;
        };
        if !std::mem::replace(flag, true) {
            work.extend(operands(&nodes[k as usize]).filter_map(|s| driver.get(s.index())));
        }
    }
    let mut keep = keep.into_iter();
    nodes
        .into_iter()
        .filter(|_| keep.next().unwrap_or(true))
        .collect()
}

/// The signals that the items of `m` other than its nodes read.
fn readers(m: &Module) -> Vec<SigId> {
    let mut out: Vec<SigId> = Vec::new();
    for r in &m.regs {
        out.extend([r.clk, r.d]);
        out.extend(r.en);
        out.extend(r.sync_rst.iter().map(|(s, _)| *s));
        out.extend(r.async_rst.iter().flat_map(|(s, _, v)| [*s, *v]));
    }
    for l in &m.latches {
        out.extend([l.en, l.d]);
    }
    for g in &m.clock_gates {
        out.extend([g.clk, g.en, g.te]);
    }
    for i in &m.insts {
        out.extend(i.conns.iter().filter(|c| c.dir == Dir::In).map(|c| c.sig));
    }
    out.extend(m.ports.iter().map(|p| p.sig));
    out
}

fn operands(n: &Node) -> impl Iterator<Item = SigId> + '_ {
    let drive = match n.op {
        Op::Tristate { en, d } => vec![en, d],
        _ => Vec::new(),
    };
    n.args.iter().copied().chain(drive)
}

/// Appends a part, joined with the last one where they are neighbours.
fn push(list: &mut Vec<Part>, p: Part) {
    if p.width == 0 {
        return;
    }
    if let Some(last) = list.last_mut()
        && last.sig == p.sig
        && last.lo + last.width == p.lo
    {
        last.width += p.width;
        return;
    }
    list.push(p);
}

/// The bits `[lo, lo + width)` of a list.
fn cut(list: &[Part], lo: u32, width: u32) -> Vec<Part> {
    let mut out = Vec::new();
    let mut at = 0;
    let end = lo + width;
    for p in list {
        let (from, to) = (at.max(lo), (at + p.width).min(end));
        if from < to {
            push(
                &mut out,
                Part {
                    sig: p.sig,
                    lo: p.lo + (from - at),
                    width: to - from,
                },
            );
        }
        at += p.width;
        if at >= end {
            break;
        }
    }
    out
}

impl Pass {
    fn width(&self, s: SigId) -> u32 {
        self.sigs.get(s.index()).map_or(0, |g| g.width)
    }

    fn new_sig(&mut self, width: u32) -> R<SigId> {
        let id = u32::try_from(self.sigs.len()).map_err(|_| {
            vec![Diagnostic::new(
                EQV0135,
                "a module has more signals than ids".to_owned(),
            )]
        })?;
        self.sigs.push(Sig { width, name: None });
        self.what.push(What::Plain);
        self.needed.push(false);
        self.reads.push(0);
        self.settled.push(false);
        Ok(SigId(id))
    }

    fn emit(&mut self, op: Op, args: Vec<SigId>, width: u32) -> R<SigId> {
        let out = self.new_sig(width)?;
        self.settled[out.index()] = is_operator(&op);
        self.out.push(Node { op, args, out });
        Ok(out)
    }

    /// The parts of `s`. A signal that is not known yet is its own part and needs its driver.
    fn list(&mut self, s: SigId) -> Vec<Part> {
        match self.what.get(s.index()) {
            Some(What::Wiring(list)) => return list.clone(),
            Some(What::Const(_)) => {}
            _ => {
                if let Some(n) = self.needed.get_mut(s.index()) {
                    *n = true;
                }
            }
        }
        vec![Part {
            sig: s,
            lo: 0,
            width: self.width(s),
        }]
    }

    /// The signal of one part.
    fn part(&mut self, p: Part) -> R<SigId> {
        let whole = p.lo == 0 && p.width == self.width(p.sig);
        if whole {
            self.settle(p.sig);
            return Ok(p.sig);
        }
        if let Some(s) = self.slices.get(&p) {
            return Ok(*s);
        }
        let out = if let Some(What::Const(bits)) = self.what.get(p.sig.index()) {
            let bits = bits.bits()[p.lo as usize..(p.lo + p.width) as usize].to_vec();
            self.emit(Op::Const(Bits4::new(bits)), Vec::new(), p.width)?
        } else {
            let op = Op::Slice {
                lo: p.lo,
                width: p.width,
            };
            self.emit(op, vec![p.sig], p.width)?
        };
        self.slices.insert(p, out);
        Ok(out)
    }

    /// Writes the constant `s` if no node holds it yet.
    fn settle(&mut self, s: SigId) {
        if let Some(w) = self.what.get_mut(s.index())
            && matches!(w, What::Const(_))
            && let What::Const(bits) = std::mem::replace(w, What::Plain)
        {
            self.settled[s.index()] = !bits.bits().contains(&Bit4::Z);
            self.out.push(Node {
                op: Op::Const(bits),
                args: Vec::new(),
                out: s,
            });
        }
    }

    /// The operands of the concatenation that `list` stands for, most significant first.
    fn joined(&mut self, list: &[Part]) -> R<Vec<SigId>> {
        list.iter().rev().map(|p| self.part(*p)).collect()
    }

    /// The signal of a list.
    fn signal(&mut self, list: &[Part]) -> R<SigId> {
        if let [one] = list {
            return self.part(*one);
        }
        let args = self.joined(list)?;
        let width = list.iter().map(|p| p.width).sum();
        self.emit(Op::Concat, args, width)
    }

    /// Writes the node that drives the wiring `out` from its parts.
    fn drive(&mut self, out: SigId, list: &[Part]) -> R<()> {
        let node = match list {
            [p] if !matches!(self.what[p.sig.index()], What::Const(_))
                && p.width < self.width(p.sig) =>
            {
                Node {
                    op: Op::Slice {
                        lo: p.lo,
                        width: p.width,
                    },
                    args: vec![p.sig],
                    out,
                }
            }
            _ => Node {
                op: Op::Concat,
                args: self.joined(list)?,
                out,
            },
        };
        self.out.push(node);
        Ok(())
    }

    /// Gives the wiring `out` its parts, and its node if it needs one. A signal with a name keeps
    /// it: what reads the variable reads it, and not what drives it.
    fn wire(&mut self, out: SigId, list: Vec<Part>) -> R<()> {
        let named = self.sigs.get(out.index()).is_some_and(|s| s.name.is_some());
        self.settled[out.index()] = list.iter().all(|p| self.is_settled(p.sig));
        if self.needed[out.index()] {
            self.drive(out, &list)?;
        }
        if self.reads[out.index()] > 0 && !named {
            self.what[out.index()] = What::Wiring(list);
        }
        Ok(())
    }

    /// Reads the operand `s` of a node that is no wiring: the signal that holds its value.
    fn operand(&mut self, s: SigId) -> R<SigId> {
        match self.what.get(s.index()) {
            // Its node is written already.
            Some(What::Wiring(_)) if self.needed[s.index()] => Ok(s),
            Some(What::Wiring(list)) => {
                if let [one] = list.as_slice() {
                    let one = *one;
                    return self.part(one);
                }
                let list = list.clone();
                self.drive(s, &list)?;
                self.needed[s.index()] = true;
                Ok(s)
            }
            Some(What::Const(_)) => {
                self.settle(s);
                Ok(s)
            }
            _ => {
                if let Some(n) = self.needed.get_mut(s.index()) {
                    *n = true;
                }
                Ok(s)
            }
        }
    }

    fn node(&mut self, n: Node) -> R<()> {
        let width = self.width(n.out);
        let read: Vec<SigId> = operands(&n).collect();
        match &n.op {
            Op::Const(bits) if bits.width() == width => {
                if self.needed[n.out.index()] {
                    self.settled[n.out.index()] = is_operator(&n.op);
                    self.out.push(n);
                } else {
                    self.what[n.out.index()] = What::Const(bits.clone());
                }
            }
            Op::Slice { lo, width: w }
                if n.args.len() == 1
                    && *w == width
                    && u64::from(*lo) + u64::from(*w) <= u64::from(self.width(n.args[0])) =>
            {
                let list = self.list(n.args[0]);
                self.wire(n.out, cut(&list, *lo, *w))?;
            }
            Op::Concat
                if n.args
                    .iter()
                    .map(|a| u64::from(self.width(*a)))
                    .sum::<u64>()
                    == u64::from(width) =>
            {
                let mut list = Vec::new();
                for a in n.args.iter().rev() {
                    for p in self.list(*a) {
                        push(&mut list, p);
                    }
                }
                self.wire(n.out, list)?;
            }
            _ => {
                let values = value_operands(&n);
                if values.len() > 1
                    && values
                        .iter()
                        .all(|k| self.width(n.args[*k]) == width && width > 0)
                    && let Some(list) = self.split(&n, &values, width)?
                {
                    self.wire(n.out, list)?;
                } else {
                    self.keep(n)?;
                }
            }
        }
        for s in read {
            let Some(r) = self.reads.get_mut(s.index()) else {
                continue;
            };
            *r = r.saturating_sub(1);
            if *r == 0
                && let Some(w @ What::Wiring(_)) = self.what.get_mut(s.index())
            {
                *w = What::Wiring(Vec::new());
            }
        }
        Ok(())
    }

    /// Writes the node `n` as it is, with its operands.
    fn keep(&mut self, mut n: Node) -> R<()> {
        if let Op::Tristate { en, d } = n.op {
            n.op = Op::Tristate {
                en: self.operand(en)?,
                d: self.operand(d)?,
            };
        }
        for a in &mut n.args {
            *a = self.operand(*a)?;
        }
        self.settled[n.out.index()] = is_operator(&n.op);
        self.out.push(n);
        Ok(())
    }

    /// The parts of the conditional `n` with the value operands `values`, when enough of its bits
    /// are the same in all of them: these are the parts of the operand, and a smaller conditional
    /// holds each run of the others.
    fn split(&mut self, n: &Node, values: &[usize], width: u32) -> R<Option<Vec<Part>>> {
        let lists: Vec<Vec<Part>> = values.iter().map(|k| self.list(n.args[*k])).collect();
        // The runs, the least significant first: the width, and whether all operands agree.
        let mut runs: Vec<(u32, bool)> = Vec::new();
        let mut at: Vec<(usize, u32)> = vec![(0, 0); lists.len()];
        let mut pos = 0;
        while pos < width {
            let step = lists
                .iter()
                .zip(&at)
                .filter_map(|(l, (k, off))| Some(l.get(*k)?.width - off))
                .min();
            let Some(step) = step.filter(|s| *s > 0) else {
                return Ok(None);
            };
            let here = |i: usize| {
                let (k, off) = at[i];
                let p = lists[i][k];
                Part {
                    sig: p.sig,
                    lo: p.lo + off,
                    width: step,
                }
            };
            let first = here(0);
            let same = (1..lists.len()).all(|i| self.same(first, here(i)));
            match runs.last_mut() {
                Some((w, s)) if *s == same => *w += step,
                _ => runs.push((step, same)),
            }
            for (l, (k, off)) in lists.iter().zip(&mut at) {
                *off += step;
                if *off == l[*k].width {
                    (*k, *off) = (*k + 1, 0);
                }
            }
            pos += step;
        }
        let passed: u32 = runs.iter().filter(|r| r.1).map(|r| r.0).sum();
        let left = u32::try_from(runs.iter().filter(|r| !r.1).count()).unwrap_or(u32::MAX);
        // A conditional that passes on every bit stays: its condition keeps its checks.
        if left == 0 || passed < left.saturating_mul(PASSED_PER_PIECE) {
            return Ok(None);
        }
        // The condition, and the labels of a select.
        let mut args = n.args.clone();
        for (k, a) in args.iter_mut().enumerate() {
            if !values.contains(&k) {
                *a = self.operand(*a)?;
            }
        }
        let mut out = Vec::new();
        let mut lo = 0;
        for (w, same) in runs {
            if same {
                for p in cut(&lists[0], lo, w) {
                    push(&mut out, p);
                }
            } else {
                let mut args = args.clone();
                for (k, l) in values.iter().zip(&lists) {
                    args[*k] = self.signal(&cut(l, lo, w))?;
                }
                let sig = self.emit(n.op.clone(), args, w)?;
                push(
                    &mut out,
                    Part {
                        sig,
                        lo: 0,
                        width: w,
                    },
                );
            }
            lo += w;
        }
        Ok(Some(out))
    }

    /// Whether the signal carries no drive.
    fn is_settled(&self, s: SigId) -> bool {
        match self.what.get(s.index()) {
            Some(What::Const(c)) => !c.bits().contains(&Bit4::Z),
            _ => self.settled.get(s.index()).copied().unwrap_or(false),
        }
    }

    /// Whether two parts hold the same bits, which a conditional may pass on: the same bits of one
    /// signal that carries no drive, or equal constants without a z. A conditional refuses a net
    /// that can be z and ends the drive of an undriven one, so those bits stay behind it.
    fn same(&self, a: Part, b: Part) -> bool {
        if a == b {
            return self.is_settled(a.sig);
        }
        let bits = |p: Part| match self.what.get(p.sig.index()) {
            Some(What::Const(c)) => c.bits().get(p.lo as usize..(p.lo + p.width) as usize),
            _ => None,
        };
        match (bits(a), bits(b)) {
            (Some(x), Some(y)) => x == y && !x.contains(&Bit4::Z),
            _ => false,
        }
    }
}

/// Whether `op` computes a value that carries no drive of a net, for every operand it accepts.
fn is_operator(op: &Op) -> bool {
    match op {
        Op::Const(bits) => !bits.bits().contains(&Bit4::Z),
        Op::Tristate { .. }
        | Op::Resolve
        | Op::Undriven
        | Op::Concat
        | Op::Slice { .. }
        | Op::Repl(_)
        | Op::Ext { .. } => false,
        _ => true,
    }
}

/// The positions of the operands of a conditional that hold its value, none for another node.
fn value_operands(n: &Node) -> Vec<usize> {
    let count = n.args.len();
    match n.op {
        Op::Mux { .. } if count == 3 => vec![1, 2],
        // The selector, a label and a value for each item, the default.
        Op::Select { .. } if count >= 4 && count.is_multiple_of(2) => {
            let mut out: Vec<usize> = (2..count - 1).step_by(2).collect();
            out.push(count - 1);
            out
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
