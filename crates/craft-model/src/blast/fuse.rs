//! Fused sums for the gold side: a sum of several terms, or a sum with a product, is
//! one counter tree and one final adder, as synthesis lowers it (`sc-synth` `lower/tree.rs`).
//!
//! The rules, from the synthesis order, so that gold and netlist share every counter:
//!
//! - A tree is rooted at an `Add`, `Sub` or `Neg` that no `Add`, `Sub`, `Neg` (or constant `Shl`
//!   under one) reads. Inside it a value with exactly one reader of the root width is a node:
//!   `Add` (all operands), `Sub` (first, then second negated), `Neg`, `Mul` (a product), constant
//!   `Shl` (an offset; a shift of the width or more drops the addend), `Ext` of a narrower
//!   value (one addend with the extension), and a `Slice` of the low bits of one of the arithmetic ops,
//!   whose low bits depend on the low bits of its operands only. Anything else is a plain addend.
//! - A tree with three addends or a product is built; else its ops stay plain.
//! - Rows in term order: a plain addend bit `i` at column `i + shift` (negated: the complement
//!   and a borrow in the constant); the sign bit of a sign extension counts negated. A product
//!   of two sign extensions is the Baugh-Wooley rows with the sign rows negated and no constant
//!   (the borrows come through `put`), rows `i` major; otherwise the unsigned rows; by a
//!   constant: the shifted copies of the other factor at its canonical signed digits.
//! - Constants meet in one integer placed at the end of the columns, then Dadda stages
//!   (`mul::Matrix`) and the Brent-Kung adder.
//! - A root of which only the low `n` bits are read is built with `n` columns: the low bits of a sum, a
//!   difference and a product are those of the low bits of their operands. An extension from `n`
//!   bits or more is then looked through, so `(35'(x) + 35'(a * b))[33:0]` of the source is the
//!   sum with a product that synthesis makes of it. A product outside a tree is cut the same way.
//!   What reads a signal is counted over the live nodes only (`Needs`).
//!   The other bits of the root are fresh free inputs: a reader that this module does not know of
//!   makes a claim fail and never hold.
//! - x: the root x is the OR of the x bits of every placed leaf bit, in every result bit. A bit
//!   counts when the shift since the nearest `add`, `sub` or `neg` above it leaves it inside the
//!   width (the x of such a node is one literal for all its bits), and every bit of a product
//!   factor counts.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "the builder follows the names of the page: w width, f tree, v literals, p q gates"
)]

mod join;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use super::XLit;
use super::mul::{self, Matrix};
use crate::aig::{AigBuilder, Lit};
use crate::ir::{Bit4, Module, Node, Op, SigId};
use crate::rules::Rules;

/// The seeded faults of the builder (feature `mutation-controls`).
#[derive(Clone, Copy)]
enum Hook {
    DropBorrow,
    ReverseTerms,
    DropProductRow,
    SignBitPositive,
    ProductXDropped,
    ShiftedOutBitsMakeX,
    TwoSharesFree,
    NoLookThrough,
    IgnoresExternal,
    NarrowsTooFar,
    JoinLowerIgnored,
    JoinConstOtherExt,
    JoinBoundTooLarge,
    JoinConstNarrow,
    JoinSextFactor,
}

#[cfg(feature = "mutation-controls")]
fn on(rules: Rules, h: Hook) -> bool {
    use crate::rules::Mutation as M;
    rules.mutation()
        == Some(match h {
            Hook::DropBorrow => M::FuseDropsBorrow,
            Hook::ReverseTerms => M::FuseReversesTerms,
            Hook::DropProductRow => M::FuseDropsProductRow,
            Hook::SignBitPositive => M::FuseSignBitPositive,
            Hook::ProductXDropped => M::FuseProductXDropped,
            Hook::ShiftedOutBitsMakeX => M::FuseShiftedOutBitsMakeX,
            Hook::TwoSharesFree => M::FuseTwoSharesFree,
            Hook::NoLookThrough => M::FuseNoLookThrough,
            Hook::IgnoresExternal => M::FuseIgnoresExternal,
            Hook::NarrowsTooFar => M::FuseNarrowsTooFar,
            Hook::JoinLowerIgnored => M::FuseJoinLowerIgnored,
            Hook::JoinConstOtherExt => M::FuseJoinConstOtherExt,
            Hook::JoinBoundTooLarge => M::FuseJoinBoundTooLarge,
            Hook::JoinConstNarrow => M::FuseJoinConstNarrow,
            Hook::JoinSextFactor => M::FuseJoinSextFactor,
        })
}

#[cfg(not(feature = "mutation-controls"))]
fn on(_rules: Rules, _h: Hook) -> bool {
    false
}

/// Adds the bit `l` at column `c`, or subtracts it with `neg`.
fn put(mat: &mut Matrix, c: usize, l: Lit, neg: bool, rules: Rules) {
    if neg && on(rules, Hook::DropBorrow) {
        if l != Lit::TRUE {
            mat.place(c, !l);
        }
    } else {
        mat.put(c, l, neg);
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum Ext {
    None,
    Zero,
    Sign,
}

/// The signed interval of the integer of a tree, by (signal, read as signed); `None` for no bound.
type Memo = BTreeMap<(SigId, bool), Option<(i128, i128)>>;

/// A value to collect: signal, subtracted, shift, low bits that carry x, and the extension of the
/// exact join it is inside (`None` outside one).
type Item = (SigId, bool, usize, usize, Option<Ext>);

#[derive(Copy, Clone, Debug)]
pub(crate) enum Leaf {
    /// Index into the leaf list.
    Plain(usize, Ext),
    Product(usize, usize),
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct Term {
    pub neg: bool,
    pub shift: usize,
    /// The low bits of the addend that carry x: those that no constant shift between it and the
    /// nearest `add`, `sub` or `neg` above it pushes out of the width, as in the chain.
    pub xbits: usize,
    pub leaf: Leaf,
}

/// One fused tree.
#[derive(Clone, Debug)]
pub(crate) struct Fused {
    pub leaves: Vec<SigId>,
    pub terms: Vec<Term>,
    /// The low bits of the root that something reads: the columns that are built.
    pub low: usize,
}

/// The plan of a module: the trees by root node, and the nodes inside them.
#[derive(Default)]
pub(crate) struct Plan {
    pub roots: BTreeMap<usize, Fused>,
    pub inner: BTreeSet<usize>,
    /// The products outside a tree of which only some low bits are read, with their number.
    pub cut: BTreeMap<usize, usize>,
}

struct Ctx<'a> {
    m: &'a Module,
    def: BTreeMap<SigId, usize>,
    /// The live readers of a signal.
    count: Vec<u32>,
    needs: Needs,
    /// The signed interval of the integer value of a tree read with one extension, by (signal, signed).
    memo: RefCell<Memo>,
}

/// How many low bits of each signal have to have their value, 0 for a signal that nothing reads.
///
/// Only the ops whose low result bits depend on the low bits of an operand alone, in the value and in
/// the x, pass a smaller number down: the wiring, and the arithmetic, whose x is one literal of all
/// operand bits. (The x of a sum needs the x of every operand bit. That is exact in the bits that are
/// not built too, and it depends on no value.) Every other op needs all bits of what it reads.
struct Needs(Vec<usize>);

impl Needs {
    /// `outside` are the signals that something else than a node reads.
    fn new(m: &Module, def: &BTreeMap<SigId, usize>, outside: &[SigId]) -> Needs {
        let mut needs = Needs(vec![0; m.sigs.len()]);
        for s in outside {
            needs.raise(m, *s, usize::MAX);
        }
        // Each node after its readers. A cycle, which the blaster refuses, leaves nodes out.
        let mut readers = vec![0u32; m.nodes.len()];
        for n in &m.nodes {
            for j in operands(n).filter_map(|a| def.get(&a)) {
                readers[*j] += 1;
            }
        }
        let mut ready: Vec<usize> = (0..readers.len()).filter(|i| readers[*i] == 0).collect();
        let mut done = 0;
        while let Some(i) = ready.pop() {
            done += 1;
            needs.pass_down(m, &m.nodes[i]);
            for j in operands(&m.nodes[i]).filter_map(|a| def.get(&a)) {
                readers[*j] -= 1;
                if readers[*j] == 0 {
                    ready.push(*j);
                }
            }
        }
        if done < m.nodes.len() {
            for (n, s) in needs.0.iter_mut().zip(&m.sigs) {
                *n = s.width as usize;
            }
        }
        needs
    }

    fn of(&self, s: SigId) -> usize {
        self.0.get(s.index()).copied().unwrap_or(0)
    }

    fn raise(&mut self, m: &Module, s: SigId, n: usize) {
        if let Some(x) = self.0.get_mut(s.index()) {
            // A signal that a live node reads is live, also when no bit of its value matters: its x does.
            *x = (*x).max(n.max(1).min(width(m, s)));
        }
    }

    fn pass_down(&mut self, m: &Module, n: &Node) {
        let need = self.of(n.out);
        if need == 0 {
            return;
        }
        match &n.op {
            Op::Slice { lo, .. } => self.raise(m, n.args[0], *lo as usize + need),
            Op::Concat => {
                let mut below = 0;
                for a in n.args.iter().rev() {
                    self.raise(m, *a, need.saturating_sub(below));
                    below += width(m, *a);
                }
            }
            Op::Ext { .. } | Op::Repl(_) | Op::Add | Op::Sub | Op::Neg | Op::Mul => {
                for a in &n.args {
                    self.raise(m, *a, need);
                }
            }
            Op::Shl => {
                self.raise(m, n.args[0], need);
                self.raise(m, n.args[1], usize::MAX);
            }
            _ => {
                for a in operands(n) {
                    self.raise(m, a, usize::MAX);
                }
            }
        }
    }
}

/// The signals that a node reads.
fn operands(n: &Node) -> impl Iterator<Item = SigId> + '_ {
    let drive = match n.op {
        Op::Tristate { en, d } => [Some(en), Some(d)],
        _ => [None, None],
    };
    n.args.iter().copied().chain(drive.into_iter().flatten())
}

fn width(m: &Module, s: SigId) -> usize {
    m.sigs.get(s.index()).map_or(0, |x| x.width as usize)
}

impl Ctx<'_> {
    fn const_shift(&self, node: usize) -> Option<usize> {
        let n = &self.m.nodes[node];
        if n.op != Op::Shl {
            return None;
        }
        let amount = *self.def.get(n.args.get(1)?)?;
        let Op::Const(b) = &self.m.nodes[amount].op else {
            return None;
        };
        let mut v: usize = 0;
        for (i, bit) in b.bits().iter().enumerate() {
            match bit {
                Bit4::Zero => {}
                Bit4::One if i < 32 => v |= 1 << i,
                Bit4::One => return Some(usize::MAX),
                _ => return None,
            }
        }
        Some(v)
    }

    /// Whether slice `n` cuts a sum, a product or a constant shift that nothing else reads.
    fn is_cut_arithmetic(&self, n: &Node) -> bool {
        let of = match n.args[..] {
            [v] if self.count[v.index()] == 1 => self.def.get(&v),
            _ => None,
        };
        of.is_some_and(|&j| match self.m.nodes[j].op {
            Op::Add | Op::Sub | Op::Neg | Op::Mul => true,
            Op::Shl => self.const_shift(j).is_some(),
            _ => false,
        })
    }

    /// Collects the addends under the roots `start` (value, subtracted, shift, low bits that carry x)
    /// into `out`, in operand order, and the nodes inside the tree of `low` columns into `skip`. A
    /// value is inside when this is its only reader and it has all the columns. An explicit stack, so the depth of the sum takes no stack: a
    /// chain of 20000 additions is as cheap as one of three.
    fn collect(
        &self,
        low: usize,
        rules: Rules,
        start: Vec<Item>,
        leaves: &mut Vec<SigId>,
        out: &mut Vec<Term>,
        skip: &mut Vec<usize>,
    ) {
        let mut stack = start;
        while let Some((v, neg, shift, xbits, join)) = stack.pop() {
            if let Some(e) = join {
                self.collect_join(
                    v,
                    e,
                    (neg, shift, xbits),
                    low,
                    rules,
                    &mut join::Acc {
                        stack: &mut stack,
                        leaves: &mut *leaves,
                        out: &mut *out,
                        skip: &mut *skip,
                    },
                );
                continue;
            }
            let mut plain = |s: SigId, ext: Ext| {
                leaves.push(s);
                out.push(Term {
                    neg,
                    shift,
                    xbits,
                    leaf: Leaf::Plain(leaves.len() - 1, ext),
                });
            };
            // Wiring that changes nothing (a one-operand concatenation, a whole-width slice, a
            // replication once) is no node of the Word IR: look through it.
            let mut v = v;
            while !on(rules, Hook::NoLookThrough)
                && self.count[v.index()] == 1
                && width(self.m, v) >= low
            {
                let Some(&j) = self.def.get(&v) else { break };
                let n = &self.m.nodes[j];
                let w = width(self.m, v);
                let same = match &n.op {
                    Op::Concat | Op::Repl(1) => n.args.len() == 1,
                    Op::Slice { lo: 0, width: sw } => *sw as usize == w && n.args.len() == 1,
                    _ => false,
                };
                if !same || width(self.m, n.args[0]) != w {
                    break;
                }
                skip.push(j);
                v = n.args[0];
            }
            let node = self.def.get(&v).copied();
            let w = width(self.m, v);
            let inner = self.count[v.index()] == 1 && w >= low;
            let Some(node) = node.filter(|_| inner) else {
                plain(v, Ext::None);
                continue;
            };
            let n = &self.m.nodes[node];
            match &n.op {
                Op::Add => {
                    skip.push(node);
                    for &a in n.args.iter().rev() {
                        stack.push((a, neg, shift, usize::MAX, None));
                    }
                }
                Op::Sub if n.args.len() == 2 => {
                    skip.push(node);
                    stack.push((n.args[1], !neg, shift, usize::MAX, None));
                    stack.push((n.args[0], neg, shift, usize::MAX, None));
                }
                Op::Neg if n.args.len() == 1 => {
                    skip.push(node);
                    stack.push((n.args[0], !neg, shift, usize::MAX, None));
                }
                Op::Mul if n.args.len() == 2 => {
                    skip.push(node);
                    leaves.push(n.args[0]);
                    leaves.push(n.args[1]);
                    out.push(Term {
                        neg,
                        shift,
                        xbits: usize::MAX,
                        leaf: Leaf::Product(leaves.len() - 2, leaves.len() - 1),
                    });
                }
                Op::Shl => match self.const_shift(node) {
                    Some(k) => {
                        // A shift out of the columns leaves no value. Out of the width it leaves
                        // no x either: the addend is 0, and its `shl` stays a node of its own (it
                        // is not skipped), so that a z operand is refused there as in the chain of
                        // ops.
                        let x = xbits.min(w).saturating_sub(k);
                        if let Some(sh) = shift.checked_add(k).filter(|sh| *sh < low) {
                            skip.push(node);
                            stack.push((n.args[0], neg, sh, x, None));
                        } else if x > 0 {
                            plain(v, Ext::None);
                        }
                    }
                    None => plain(v, Ext::None),
                },
                // The low bits of a wider sum or product depend on the low bits of its operands only.
                Op::Slice { lo: 0, width: sw } if self.is_cut_arithmetic(n) => {
                    skip.push(node);
                    stack.push((n.args[0], neg, shift, xbits.min(*sw as usize), None));
                }
                Op::Ext { signed, .. } if n.args.len() == 1 => {
                    let x = n.args[0];
                    if width(self.m, x) < low {
                        skip.push(node);
                        let ext = if *signed { Ext::Sign } else { Ext::Zero };
                        if self.joinable(x, *signed, rules) {
                            stack.push((x, neg, shift, xbits, Some(ext)));
                        } else {
                            plain(x, ext);
                        }
                    } else if width(self.m, x) < w {
                        skip.push(node);
                        stack.push((x, neg, shift, xbits, None));
                    } else {
                        plain(v, Ext::None);
                    }
                }
                _ => plain(v, Ext::None),
            }
        }
    }
}

/// The signals that no node of `m` reads: the results of a module without a list of outside readers.
pub(crate) fn results(m: &Module) -> Vec<SigId> {
    let read: BTreeSet<SigId> = m.nodes.iter().flat_map(operands).collect();
    let outs = m.nodes.iter().map(|n| n.out);
    outs.filter(|s| !read.contains(s)).collect()
}

/// Finds the trees of a module.
pub(crate) fn plan(m: &Module, external: &[SigId], rules: Rules) -> Plan {
    let mut outside: Vec<SigId> = m.ports.iter().map(|p| p.sig).collect();
    if !on(rules, Hook::IgnoresExternal) {
        outside.extend(external);
    }
    for r in &m.regs {
        outside.extend([r.clk, r.d]);
        outside.extend(r.en);
        outside.extend(r.sync_rst.as_ref().map(|x| x.0));
        if let Some((a, _, v)) = &r.async_rst {
            outside.extend([*a, *v]);
        }
    }
    for l in &m.latches {
        outside.extend([l.en, l.d]);
    }
    for g in &m.clock_gates {
        outside.extend([g.clk, g.en, g.te]);
    }
    for inst in &m.insts {
        outside.extend(inst.conns.iter().map(|c| c.sig));
    }
    let def: BTreeMap<SigId, usize> = m.nodes.iter().map(|n| n.out).zip(0..).collect();
    let mut needs = if rules.read_bits_only() {
        Needs::new(m, &def, &outside)
    } else {
        Needs(m.sigs.iter().map(|s| s.width as usize).collect())
    };
    if on(rules, Hook::NarrowsTooFar) {
        needs.0.iter_mut().filter(|n| **n > 1).for_each(|n| *n -= 1);
    }
    let mut cx = Ctx {
        m,
        def,
        count: vec![0; m.sigs.len()],
        needs,
        memo: RefCell::new(BTreeMap::new()),
    };
    let live = |cx: &Ctx<'_>, n: &Node| cx.needs.of(n.out) > 0;
    let nodes = m.nodes.iter().filter(|n| live(&cx, n)).flat_map(operands);
    let read: Vec<SigId> = nodes.chain(outside).collect();
    for s in read {
        if let Some(c) = cx.count.get_mut(s.index()) {
            *c += 1;
        }
    }
    let mut plan = Plan::default();
    // A tree is found from its root, so each node comes after those that read it.
    let mut order: Vec<usize> = Vec::new();
    let mut readers = vec![0u32; m.nodes.len()];
    for n in m.nodes.iter().filter(|n| live(&cx, n)) {
        for j in operands(n).filter_map(|a| cx.def.get(&a)) {
            readers[*j] += 1;
        }
    }
    let is_top = |i: &usize| readers[*i] == 0 && live(&cx, &m.nodes[*i]);
    let mut ready: Vec<usize> = (0..readers.len()).filter(is_top).collect();
    while let Some(i) = ready.pop() {
        order.push(i);
        for j in operands(&m.nodes[i]).filter_map(|a| cx.def.get(&a)) {
            readers[*j] -= 1;
            if readers[*j] == 0 {
                ready.push(*j);
            }
        }
    }
    for i in order {
        let n = &m.nodes[i];
        if plan.inner.contains(&i) {
            continue;
        }
        let low = cx.needs.of(n.out);
        if matches!(n.op, Op::Mul) && low < width(m, n.out) {
            plan.cut.insert(i, low);
        }
        if !matches!(n.op, Op::Add | Op::Sub | Op::Neg) {
            continue;
        }
        let (mut leaves, mut terms, mut skip) = (Vec::new(), Vec::new(), Vec::new());
        let all = usize::MAX;
        let start: Vec<Item> = match n.op {
            Op::Add => n
                .args
                .iter()
                .rev()
                .map(|a| (*a, false, 0, all, None))
                .collect(),
            Op::Sub if n.args.len() == 2 => {
                vec![
                    (n.args[1], true, 0, all, None),
                    (n.args[0], false, 0, all, None),
                ]
            }
            Op::Neg if n.args.len() == 1 => vec![(n.args[0], true, 0, all, None)],
            _ => continue,
        };
        cx.collect(low, rules, start, &mut leaves, &mut terms, &mut skip);
        let product = terms.iter().any(|t| matches!(t.leaf, Leaf::Product(..)));
        if terms.len() < 3 && !product {
            continue;
        }
        plan.inner.extend(skip);
        plan.roots.insert(i, Fused { leaves, terms, low });
    }
    // A node that nothing reads and that reads a signal without a value has none either.
    let mut dead: Vec<Vec<usize>> = vec![Vec::new(); m.sigs.len()];
    for (i, n) in m.nodes.iter().enumerate().filter(|(_, n)| !live(&cx, n)) {
        for a in operands(n) {
            dead[a.index()].push(i);
        }
    }
    let mut work: Vec<usize> = plan.inner.iter().copied().collect();
    while let Some(i) = work.pop() {
        for j in std::mem::take(&mut dead[m.nodes[i].out.index()]) {
            if plan.inner.insert(j) {
                work.push(j);
            }
        }
    }
    plan
}

/// The node the blaster sees for a root: an `Add` of the leaves.
pub(crate) fn root_node(m: &Module, root: usize, f: &Fused) -> Node {
    Node {
        op: Op::Add,
        args: f.leaves.clone(),
        out: m.nodes[root].out,
    }
}

/// The bits of a root that nothing reads: fresh free inputs after the bits in `low`, with the x of the
/// root. A value that has a reader all the same proves nothing, because a claim is about every value of
/// an input.
pub(crate) fn unread(mut low: Vec<XLit>, w: usize, x: Lit, aig: &mut AigBuilder) -> Vec<XLit> {
    while low.len() < w {
        let v = aig.input(format!("unread_{}", aig.num_inputs()));
        low.push(XLit { v, x });
    }
    low
}

/// Builds the sum of a tree. `args[k]` are the bits of `leaves[k]`, `width` is the width of the root.
pub(crate) fn blast(
    f: &Fused,
    args: &[&[XLit]],
    width: usize,
    two: bool,
    rules: Rules,
    aig: &mut AigBuilder,
) -> Vec<XLit> {
    let v: Vec<Vec<Lit>> = args
        .iter()
        .map(|a| a.iter().map(|b| b.v).collect())
        .collect();
    let w = f.low;
    let mut mat = Matrix::new(w);
    let mut xs: Vec<Lit> = Vec::new();
    let mut terms = f.terms.clone();
    if on(rules, Hook::ReverseTerms) {
        terms.reverse();
    }
    for t in &terms {
        let sh = t.shift;
        match t.leaf {
            Leaf::Plain(k, ext) => {
                let n = v[k].len();
                for (i, l) in v[k].iter().enumerate() {
                    let sign = ext == Ext::Sign && i + 1 == n && !on(rules, Hook::SignBitPositive);
                    put(&mut mat, i + sh, *l, t.neg ^ sign, rules);
                    if i < t.xbits || on(rules, Hook::ShiftedOutBitsMakeX) {
                        xs.push(args[k][i].x);
                    }
                }
            }
            Leaf::Product(ka, kb) => {
                let (la, lb) = (&v[ka], &v[kb]);
                if !on(rules, Hook::ProductXDropped) {
                    for k in [ka, kb] {
                        xs.extend(args[k].iter().map(|b| b.x));
                    }
                }
                let split = match (mul::const_value(la), mul::const_value(lb)) {
                    (_, Some(c)) => Some((la, c)),
                    (Some(c), None) => Some((lb, c)),
                    _ => None,
                };
                if let Some((x, c)) = split {
                    // A constant inside a join is a narrower value than the columns: its digits are those of
                    // its value at the width of the columns, not at its own width (the canonical digits of
                    // a constant with the top bit set carry past it).
                    let mut c = c;
                    if c.len() < w && !on(rules, Hook::JoinConstNarrow) {
                        c.resize(w, false);
                    }
                    for (d, negative) in mul::csd_digits(&c) {
                        for (i, l) in x.iter().enumerate() {
                            put(&mut mat, i + d + sh, *l, t.neg ^ negative, rules);
                        }
                    }
                    continue;
                }
                if let (Some(n), Some(k)) = (mul::sign_w(la), mul::sign_w(lb)) {
                    for (i, x) in la.iter().enumerate().take(n) {
                        if i == 0 && on(rules, Hook::DropProductRow) {
                            continue;
                        }
                        for (j, y) in lb.iter().enumerate().take(k) {
                            let col = i + j + sh;
                            if col >= w {
                                continue;
                            }
                            let p = mul::pp(aig, *x, *y);
                            put(
                                &mut mat,
                                col,
                                p,
                                t.neg ^ ((i == n - 1) != (j == k - 1)),
                                rules,
                            );
                        }
                    }
                    continue;
                }
                for (i, x) in la.iter().enumerate() {
                    if i == 0 && on(rules, Hook::DropProductRow) {
                        continue;
                    }
                    for (j, y) in lb.iter().enumerate() {
                        let col = i + j + sh;
                        if col >= w {
                            break;
                        }
                        let p = mul::pp(aig, *x, *y);
                        put(&mut mat, col, p, t.neg, rules);
                    }
                }
            }
        }
    }
    let sum = mul::sum_matrix(aig, mat);
    let mut xall = Lit::FALSE;
    // A constant 0 x rail adds no gate: an x rail that is structurally 0 stays the constant.
    for x in xs.into_iter().filter(|x| *x != Lit::FALSE) {
        xall = if xall == Lit::FALSE {
            x
        } else {
            !aig.and(!xall, !x)
        };
    }
    let shared_free = if two && xall != Lit::FALSE && on(rules, Hook::TwoSharesFree) {
        Some(aig.input(format!("arith_free_{}", aig.num_inputs())))
    } else {
        None
    };
    let low = sum
        .into_iter()
        .map(|r| {
            if !two {
                XLit { v: r, x: xall }
            } else if xall == Lit::FALSE {
                XLit::defined(r)
            } else {
                // As the chain of adders: every result bit that may be x is a fresh free value.
                let free = shared_free
                    .unwrap_or_else(|| aig.input(format!("arith_free_{}", aig.num_inputs())));
                let p = aig.and(xall, free);
                let q = aig.and(!xall, r);
                XLit::defined(!aig.and(!p, !q))
            }
        })
        .collect();
    unread(low, width, if two { Lit::FALSE } else { xall }, aig)
}

/// What an addend of a fused tree is, as the record of synthesis keeps it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TermKind {
    /// A value of the width of the root.
    Plain,
    /// A narrower value, zero extended.
    Zext,
    /// A narrower value, sign extended.
    Sext,
    /// A product.
    Product,
}

/// One addend of a tree: its sign, its shift and what it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TermShape {
    /// Subtracted.
    pub neg: bool,
    /// The shift of the columns.
    pub shift: u32,
    /// What it is.
    pub kind: TermKind,
}

/// The shape of a fused tree: the width of its root and its addends in the order of the sum.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TreeShape {
    /// The width of the root.
    pub width: u32,
    /// The addends.
    pub terms: Vec<TermShape>,
}

/// The shapes of the trees that `Rules::fuse_sums` builds in `m`, in node order. A test of the
/// layers above compares them with the record of the synthesis lowering, so a change of one
/// side's rules without the other shows.
#[must_use]
pub fn shapes(m: &Module) -> Vec<TreeShape> {
    plan(m, &results(m), Rules::exact())
        .roots
        .iter()
        .map(|(root, f)| TreeShape {
            width: u32::try_from(width(m, m.nodes[*root].out)).unwrap_or(u32::MAX),
            terms: f
                .terms
                .iter()
                .map(|t| TermShape {
                    neg: t.neg,
                    shift: u32::try_from(t.shift).unwrap_or(u32::MAX),
                    kind: match t.leaf {
                        Leaf::Plain(_, Ext::None) => TermKind::Plain,
                        Leaf::Plain(_, Ext::Zero) => TermKind::Zext,
                        Leaf::Plain(_, Ext::Sign) => TermKind::Sext,
                        Leaf::Product(..) => TermKind::Product,
                    },
                })
                .collect(),
        })
        .collect()
}
