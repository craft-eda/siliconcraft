//! Fused sums for the gold side: a sum of several terms, or a sum with a product, is
//! one counter tree and one final adder, as synthesis lowers it (`sc-synth` `lower/tree.rs`).
//!
//! The rules, from the synthesis order, so that gold and netlist share every counter:
//!
//! - A tree is rooted at an `Add`, `Sub` or `Neg` that no `Add`, `Sub`, `Neg` (or constant `Shl`
//!   under one) reads. Inside it a value with exactly one reader of the root width is a node:
//!   `Add` (all operands), `Sub` (first, then second negated), `Neg`, `Mul` (a product), constant
//!   `Shl` (an offset; a shift of the width or more drops the addend), `Ext` of a narrower
//!   value (one addend with the extension). Anything else is a plain addend.
//! - A tree with three addends or a product is built; else its ops stay plain.
//! - Rows in term order: a plain addend bit `i` at column `i + shift` (negated: the complement
//!   and a borrow in the constant); the sign bit of a sign extension counts negated. A product
//!   of two sign extensions is the Baugh-Wooley rows with the sign rows negated and no constant
//!   (the borrows come through `put`), rows `i` major; otherwise the unsigned rows; by a
//!   constant: the shifted copies of the other factor at its canonical signed digits.
//! - Constants meet in one integer placed at the end of the columns, then Dadda stages
//!   (`mul::Matrix`) and the Brent-Kung adder.
//! - x: the root x is the OR of the x bits of every placed leaf bit, in every result bit. A bit
//!   counts when the shift since the nearest `add`, `sub` or `neg` above it leaves it inside the
//!   width (the x of such a node is one literal for all its bits), and every bit of a product
//!   factor counts.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "the builder follows the names of the page: w width, f tree, v literals, p q gates"
)]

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
    /// The shift since the nearest `add`, `sub` or `neg` above the addend: the bits of the
    /// addend that this shift pushes out of the width carry no x, as in the chain.
    pub xshift: usize,
    pub leaf: Leaf,
}

/// One fused tree.
#[derive(Clone, Debug)]
pub(crate) struct Fused {
    pub leaves: Vec<SigId>,
    pub terms: Vec<Term>,
}

/// The plan of a module: the trees by root node, and the nodes inside them.
#[derive(Default)]
pub(crate) struct Plan {
    pub roots: BTreeMap<usize, Fused>,
    pub inner: BTreeSet<usize>,
}

struct Ctx<'a> {
    m: &'a Module,
    def: BTreeMap<SigId, usize>,
    /// Readers of a signal: count and, when one, the node.
    count: Vec<u32>,
    reader: Vec<Option<usize>>,
}

fn width(m: &Module, s: SigId) -> usize {
    m.sigs.get(s.index()).map_or(0, |x| x.width as usize)
}

impl Ctx<'_> {
    fn read(&mut self, s: SigId, node: Option<usize>) {
        if let Some(c) = self.count.get_mut(s.index()) {
            *c += 1;
            self.reader[s.index()] = node;
        }
    }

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

    fn single(&self, v: SigId) -> Option<usize> {
        if self.count[v.index()] == 1 {
            self.reader[v.index()]
        } else {
            None
        }
    }

    /// Whether the value `v` is inside a tree: its only reader is an `add`, `sub` or `neg`, or a
    /// constant `shl` that is inside one in turn (a loop, not a recursion: a chain of shifts of
    /// any length takes no stack).
    fn absorbed(&self, v: SigId) -> bool {
        let mut v = v;
        loop {
            let Some(r) = self.single(v) else {
                return false;
            };
            let n = &self.m.nodes[r];
            match n.op {
                Op::Add | Op::Sub | Op::Neg => return true,
                Op::Shl if self.const_shift(r).is_some() && n.args.first() == Some(&v) => {
                    v = n.out;
                }
                _ => return false,
            }
        }
    }

    /// Collects the addends under the roots `start` (value, subtracted, shift, shift since the
    /// nearest `add`, `sub` or `neg` above) into `out`, in operand order, and the nodes inside
    /// the tree into `skip`. An explicit stack, so the depth of the sum takes no stack: a
    /// chain of 20000 additions is as cheap as one of three.
    fn collect(
        &self,
        w: usize,
        rules: Rules,
        start: Vec<(SigId, bool, usize, usize)>,
        leaves: &mut Vec<SigId>,
        out: &mut Vec<Term>,
        skip: &mut Vec<usize>,
    ) {
        let mut stack = start;
        while let Some((v, neg, shift, xs)) = stack.pop() {
            let mut plain = |s: SigId, ext: Ext| {
                leaves.push(s);
                out.push(Term {
                    neg,
                    shift,
                    xshift: xs,
                    leaf: Leaf::Plain(leaves.len() - 1, ext),
                });
            };
            // Wiring that changes nothing (a one-operand concatenation, a whole-width slice, a
            // replication once) is no node of the Word IR: look through it.
            let mut v = v;
            while !on(rules, Hook::NoLookThrough)
                && self.count[v.index()] == 1
                && width(self.m, v) == w
            {
                let Some(&j) = self.def.get(&v) else { break };
                let n = &self.m.nodes[j];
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
            let inner = self.count[v.index()] == 1 && width(self.m, v) == w;
            let Some(node) = node.filter(|_| inner) else {
                plain(v, Ext::None);
                continue;
            };
            let n = &self.m.nodes[node];
            match &n.op {
                Op::Add => {
                    skip.push(node);
                    for &a in n.args.iter().rev() {
                        stack.push((a, neg, shift, 0));
                    }
                }
                Op::Sub if n.args.len() == 2 => {
                    skip.push(node);
                    stack.push((n.args[1], !neg, shift, 0));
                    stack.push((n.args[0], neg, shift, 0));
                }
                Op::Neg if n.args.len() == 1 => {
                    skip.push(node);
                    stack.push((n.args[0], !neg, shift, 0));
                }
                Op::Mul if n.args.len() == 2 => {
                    skip.push(node);
                    leaves.push(n.args[0]);
                    leaves.push(n.args[1]);
                    out.push(Term {
                        neg,
                        shift,
                        xshift: 0,
                        leaf: Leaf::Product(leaves.len() - 2, leaves.len() - 1),
                    });
                }
                Op::Shl => match self.const_shift(node) {
                    Some(k) => {
                        // A shift of `w` or more leaves nothing: the addend is 0. Its `shl`
                        // stays a node of its own (it is not skipped), so that a z operand
                        // is refused there as in the chain of ops.
                        if let Some(sh) = shift.checked_add(k).filter(|sh| *sh < w) {
                            skip.push(node);
                            stack.push((n.args[0], neg, sh, xs.saturating_add(k)));
                        }
                    }
                    None => plain(v, Ext::None),
                },
                Op::Ext { signed, .. } if n.args.len() == 1 => {
                    let x = n.args[0];
                    if width(self.m, x) < w {
                        skip.push(node);
                        plain(x, if *signed { Ext::Sign } else { Ext::Zero });
                    } else {
                        plain(v, Ext::None);
                    }
                }
                _ => plain(v, Ext::None),
            }
        }
    }
}

/// Finds the trees of a module.
pub(crate) fn plan(m: &Module, external: &[SigId], rules: Rules) -> Plan {
    let mut cx = Ctx {
        m,
        def: BTreeMap::new(),
        count: vec![0; m.sigs.len()],
        reader: vec![None; m.sigs.len()],
    };
    for (i, n) in m.nodes.iter().enumerate() {
        cx.def.insert(n.out, i);
    }
    for (i, n) in m.nodes.iter().enumerate() {
        for &a in &n.args {
            cx.read(a, Some(i));
        }
        if let Op::Tristate { en, d } = n.op {
            cx.read(en, Some(i));
            cx.read(d, Some(i));
        }
    }
    if !on(rules, Hook::IgnoresExternal) {
        for s in external {
            cx.read(*s, None);
        }
    }
    for p in &m.ports {
        cx.read(p.sig, None);
    }
    for r in &m.regs {
        for s in [
            Some(r.clk),
            Some(r.d),
            r.en,
            r.sync_rst.as_ref().map(|x| x.0),
        ]
        .into_iter()
        .flatten()
        {
            cx.read(s, None);
        }
        if let Some((a, _, v)) = &r.async_rst {
            cx.read(*a, None);
            cx.read(*v, None);
        }
    }
    for l in &m.latches {
        cx.read(l.en, None);
        cx.read(l.d, None);
    }
    for g in &m.clock_gates {
        for s in [g.clk, g.en, g.te] {
            cx.read(s, None);
        }
    }
    for inst in &m.insts {
        for c in &inst.conns {
            cx.read(c.sig, None);
        }
    }
    let mut plan = Plan::default();
    for (i, n) in m.nodes.iter().enumerate() {
        if !matches!(n.op, Op::Add | Op::Sub | Op::Neg) || cx.absorbed(n.out) {
            continue;
        }
        let w = width(m, n.out);
        let (mut leaves, mut terms, mut skip) = (Vec::new(), Vec::new(), Vec::new());
        let start: Vec<(SigId, bool, usize, usize)> = match n.op {
            Op::Add => n.args.iter().rev().map(|a| (*a, false, 0, 0)).collect(),
            Op::Sub if n.args.len() == 2 => {
                vec![(n.args[1], true, 0, 0), (n.args[0], false, 0, 0)]
            }
            Op::Neg if n.args.len() == 1 => vec![(n.args[0], true, 0, 0)],
            _ => continue,
        };
        cx.collect(w, rules, start, &mut leaves, &mut terms, &mut skip);
        let product = terms.iter().any(|t| matches!(t.leaf, Leaf::Product(..)));
        if terms.len() < 3 && !product {
            continue;
        }
        plan.inner.extend(skip);
        plan.roots.insert(i, Fused { leaves, terms });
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

/// Builds the sum of a tree. `args[k]` are the bits of `leaves[k]`.
pub(crate) fn blast(
    f: &Fused,
    args: &[&[XLit]],
    w: usize,
    two: bool,
    rules: Rules,
    aig: &mut AigBuilder,
) -> Vec<XLit> {
    let v: Vec<Vec<Lit>> = args
        .iter()
        .map(|a| a.iter().map(|b| b.v).collect())
        .collect();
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
                    if i + t.xshift < w || on(rules, Hook::ShiftedOutBitsMakeX) {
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
    sum.into_iter()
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
        .collect()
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
    plan(m, &[], Rules::exact())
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
