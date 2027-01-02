//! The exact extension join of a fused sum.
//!
//! `zext_W(x)` (or `sext_W(x)`) of an `x` of width `n` that is an `add`, `sub`, `neg`, `mul` or
//! constant `shl` tree with one reader joins the outer tree when the integer value of `x` lies in
//! `[0, 2^n)` (for `sext`: `[-2^(n-1), 2^(n-1))`): then the extension of the `n` bit value is that
//! integer, and the sum of the tree read as integers is the value.
//!
//! The bound is this module's own: the signed interval (minimum and maximum) of the integer that
//! the join emits, over the tree of `x` only. Every leaf is read with exactly the extension the
//! join emits (the extension of the join; a narrower value under an `Ext` node of the tree, its
//! own). A product is bounded only when each factor is a constant or a zero
//! extension of a narrower value (the forms
//! that the product builder reads as the unsigned rows of the factor bits), by the four corners of
//! the factor intervals. Values are `i128` with checked operations, and a tree of 120 bits or more
//! has no bound, so the extension stays an operand: a missed join, never a wrong result.

use super::{Ctx, Ext, Hook, Item, Leaf, Term, on, width};
use crate::ir::{Bit4, Op, SigId};
use crate::rules::Rules;

/// The widest value that has a bound.
const MAX_BITS: usize = 120;

type Iv = (i128, i128);

/// What a value is inside a join.
#[derive(Clone, Copy)]
enum Shape {
    Leaf,
    Add(usize),
    Sub(usize),
    Neg(usize),
    Mul(usize),
    Shl(usize, usize),
    /// A narrower value under an extension (signed), its node.
    Ext(usize, bool),
}

/// The lists that a collection fills: the values still to collect, the leaves, the addends and
/// the nodes inside the tree.
pub(super) struct Acc<'a> {
    pub stack: &'a mut Vec<Item>,
    pub leaves: &'a mut Vec<SigId>,
    pub out: &'a mut Vec<Term>,
    pub skip: &'a mut Vec<usize>,
}

impl Ctx<'_> {
    fn shape(&self, v: SigId) -> Shape {
        if self.count[v.index()] != 1 {
            return Shape::Leaf;
        }
        let Some(&j) = self.def.get(&v) else {
            return Shape::Leaf;
        };
        let n = &self.m.nodes[j];
        match &n.op {
            Op::Add if !n.args.is_empty() => Shape::Add(j),
            Op::Sub if n.args.len() == 2 => Shape::Sub(j),
            Op::Neg if n.args.len() == 1 => Shape::Neg(j),
            Op::Mul if n.args.len() == 2 => Shape::Mul(j),
            Op::Shl => match self.const_shift(j) {
                Some(k) if k < MAX_BITS && k < width(self.m, v) => Shape::Shl(j, k),
                _ => Shape::Leaf,
            },
            Op::Ext { signed, .. }
                if n.args.len() == 1 && width(self.m, n.args[0]) < width(self.m, v) =>
            {
                Shape::Ext(j, *signed)
            }
            _ => Shape::Leaf,
        }
    }

    fn is_tree(&self, v: SigId) -> bool {
        matches!(
            self.shape(v),
            Shape::Add(_) | Shape::Sub(_) | Shape::Neg(_) | Shape::Mul(_) | Shape::Shl(..)
        )
    }

    /// The value of a constant read as `signed` or not, or `None`.
    fn const_value(&self, v: SigId, signed: bool) -> Option<i128> {
        let &j = self.def.get(&v)?;
        let Op::Const(b) = &self.m.nodes[j].op else {
            return None;
        };
        let bits = b.bits();
        let n = bits.len();
        if n == 0 || n >= MAX_BITS {
            return None;
        }
        let mut val: i128 = 0;
        for (i, bit) in bits.iter().enumerate() {
            match bit {
                Bit4::Zero => {}
                Bit4::One => val |= 1 << i,
                _ => return None,
            }
        }
        if signed && bits[n - 1] == Bit4::One {
            val -= 1 << n;
        }
        Some(val)
    }

    /// The interval of a leaf: a constant by its value, else every pattern of its width.
    fn leaf(&self, v: SigId, signed: bool) -> Option<Iv> {
        if let Some(c) = self.const_value(v, signed) {
            return Some((c, c));
        }
        let n = width(self.m, v);
        if n == 0 || n >= MAX_BITS {
            return None;
        }
        Some(if signed {
            (-(1i128 << (n - 1)), (1i128 << (n - 1)) - 1)
        } else {
            (0, (1i128 << n) - 1)
        })
    }

    /// The interval of a factor of a product of `n` bits, read as the unsigned bits of the factor:
    /// a constant, or a zero extension of a strictly narrower value. The builder reads a constant
    /// factor at the width of the columns (`blast` pads it with zeros), so its value is the
    /// unsigned value of its `n` bits.
    fn factor(&self, v: SigId, n: usize, rules: Rules) -> Option<Iv> {
        if width(self.m, v) != n {
            return None;
        }
        if let Some(c) = self.const_value(v, false) {
            return Some((c, c));
        }
        let &j = self.def.get(&v)?;
        let node = &self.m.nodes[j];
        match &node.op {
            Op::Ext { signed, .. } if !*signed || on(rules, Hook::JoinSextFactor) => {
                if node.args.len() == 1 && width(self.m, node.args[0]) < n {
                    self.leaf(node.args[0], false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Whether the interval lies in the range of an `n` bit value read as `signed` or not.
    fn fits(iv: Iv, signed: bool, n: usize, rules: Rules) -> bool {
        if n == 0 || n >= MAX_BITS {
            return false;
        }
        let slack = i128::from(on(rules, Hook::JoinBoundTooLarge));
        let (lo, hi) = if signed {
            (-(1i128 << (n - 1)), (1i128 << (n - 1)) - 1)
        } else {
            (0, (1i128 << n) - 1)
        };
        (on(rules, Hook::JoinLowerIgnored) || iv.0 >= lo) && iv.1 <= hi + slack
    }

    /// The children of `v` whose interval `v` needs.
    fn children(&self, v: SigId, signed: bool) -> Vec<(SigId, bool)> {
        if self.const_value(v, signed).is_some() {
            return Vec::new();
        }
        match self.shape(v) {
            Shape::Add(j) | Shape::Sub(j) | Shape::Neg(j) => {
                self.m.nodes[j].args.iter().map(|a| (*a, signed)).collect()
            }
            Shape::Shl(j, _) => vec![(self.m.nodes[j].args[0], signed)],
            Shape::Ext(j, s2) => {
                let a = self.m.nodes[j].args[0];
                if self.is_tree(a) {
                    vec![(a, s2)]
                } else {
                    Vec::new()
                }
            }
            Shape::Mul(_) | Shape::Leaf => Vec::new(),
        }
    }

    #[allow(clippy::option_option, reason = "not computed, no bound, or a bound")]
    fn known(&self, v: SigId, signed: bool) -> Option<Option<Iv>> {
        self.memo.borrow().get(&(v, signed)).copied()
    }

    fn compute(&self, v: SigId, signed: bool, rules: Rules) -> Option<Iv> {
        let n = width(self.m, v);
        if n == 0 || n >= MAX_BITS {
            return None;
        }
        if let Some(c) = self.const_value(v, signed) {
            return Some((c, c));
        }
        let child = |a: SigId, s: bool| self.known(a, s).flatten();
        let same = |args: &[SigId]| args.iter().all(|a| width(self.m, *a) == n);
        match self.shape(v) {
            Shape::Leaf => self.leaf(v, signed),
            Shape::Add(j) => {
                let args = &self.m.nodes[j].args;
                if !same(args) {
                    return None;
                }
                let mut acc = (0i128, 0i128);
                for a in args {
                    let (lo, hi) = child(*a, signed)?;
                    acc = (acc.0.checked_add(lo)?, acc.1.checked_add(hi)?);
                }
                Some(acc)
            }
            Shape::Sub(j) => {
                let args = &self.m.nodes[j].args;
                if !same(args) {
                    return None;
                }
                let (alo, ahi) = child(args[0], signed)?;
                let (blo, bhi) = child(args[1], signed)?;
                Some((alo.checked_sub(bhi)?, ahi.checked_sub(blo)?))
            }
            Shape::Neg(j) => {
                let args = &self.m.nodes[j].args;
                if !same(args) {
                    return None;
                }
                let (lo, hi) = child(args[0], signed)?;
                Some((hi.checked_neg()?, lo.checked_neg()?))
            }
            Shape::Mul(j) => {
                let args = &self.m.nodes[j].args;
                let (a, b) = (
                    self.factor(args[0], n, rules)?,
                    self.factor(args[1], n, rules)?,
                );
                let mut corners = Vec::with_capacity(4);
                for x in [a.0, a.1] {
                    for y in [b.0, b.1] {
                        corners.push(x.checked_mul(y)?);
                    }
                }
                Some((*corners.iter().min()?, *corners.iter().max()?))
            }
            Shape::Shl(j, k) => {
                let args = &self.m.nodes[j].args;
                if !same(&args[..1]) {
                    return None;
                }
                let (lo, hi) = child(args[0], signed)?;
                let f = 1i128.checked_shl(u32::try_from(k).ok()?)?;
                Some((lo.checked_mul(f)?, hi.checked_mul(f)?))
            }
            Shape::Ext(j, s2) => {
                let a = self.m.nodes[j].args[0];
                let k = width(self.m, a);
                let joined = child(a, s2).filter(|iv| Self::fits(*iv, s2, k, rules));
                if let Some(iv) = joined.filter(|_| self.is_tree(a)) {
                    return Some(iv);
                }
                self.leaf(a, s2)
            }
        }
    }

    /// The interval of the integer that `v` gives when it is read inside a join of the extension
    /// `signed`. An explicit work list, so the depth of a tree takes no stack; each value is
    /// computed once.
    fn interval(&self, v: SigId, signed: bool, rules: Rules) -> Option<Iv> {
        let mut work = vec![(v, signed)];
        while let Some(&(s, sg)) = work.last() {
            if self.known(s, sg).is_some() {
                work.pop();
                continue;
            }
            let missing: Vec<_> = self
                .children(s, sg)
                .into_iter()
                .filter(|(a, e)| self.known(*a, *e).is_none())
                .collect();
            if missing.is_empty() {
                let r = self.compute(s, sg, rules);
                self.memo.borrow_mut().insert((s, sg), r);
                work.pop();
            } else {
                work.extend(missing);
            }
        }
        self.known(v, signed).flatten()
    }

    /// Whether the tree `x` read under the extension `signed` is exact in its own width.
    pub(super) fn joinable(&self, x: SigId, signed: bool, rules: Rules) -> bool {
        self.is_tree(x)
            && self
                .interval(x, signed, rules)
                .is_some_and(|iv| Self::fits(iv, signed, width(self.m, x), rules))
    }

    /// Collects `v`, a value inside a join of the extension `e`: the same nodes that
    /// `joinable` bounded, a leaf read with `e`.
    pub(super) fn collect_join(
        &self,
        v: SigId,
        e: Ext,
        (neg, shift, xbits): (bool, usize, usize),
        low: usize,
        rules: Rules,
        acc: &mut Acc<'_>,
    ) {
        let Acc {
            stack,
            leaves,
            out,
            skip,
        } = acc;
        let signed = e == Ext::Sign;
        let mut plain = |s: SigId, ext: Ext| {
            leaves.push(s);
            out.push(Term {
                neg,
                shift,
                xbits,
                leaf: Leaf::Plain(leaves.len() - 1, ext),
            });
        };
        if self.const_value(v, signed).is_some() {
            let other = if signed { Ext::Zero } else { Ext::Sign };
            plain(
                v,
                if on(rules, Hook::JoinConstOtherExt) {
                    other
                } else {
                    e
                },
            );
            return;
        }
        let w = width(self.m, v);
        match self.shape(v) {
            Shape::Leaf => plain(v, e),
            Shape::Add(j) => {
                skip.push(j);
                for &a in self.m.nodes[j].args.iter().rev() {
                    stack.push((a, neg, shift, usize::MAX, Some(e)));
                }
            }
            Shape::Sub(j) => {
                skip.push(j);
                let n = &self.m.nodes[j];
                stack.push((n.args[1], !neg, shift, usize::MAX, Some(e)));
                stack.push((n.args[0], neg, shift, usize::MAX, Some(e)));
            }
            Shape::Neg(j) => {
                skip.push(j);
                stack.push((self.m.nodes[j].args[0], !neg, shift, usize::MAX, Some(e)));
            }
            Shape::Mul(j) => {
                skip.push(j);
                let n = &self.m.nodes[j];
                leaves.push(n.args[0]);
                leaves.push(n.args[1]);
                out.push(Term {
                    neg,
                    shift,
                    xbits: usize::MAX,
                    leaf: Leaf::Product(leaves.len() - 2, leaves.len() - 1),
                });
            }
            Shape::Shl(j, k) => {
                let x = xbits.min(w).saturating_sub(k);
                if let Some(sh) = shift.checked_add(k).filter(|sh| *sh < low) {
                    skip.push(j);
                    stack.push((self.m.nodes[j].args[0], neg, sh, x, Some(e)));
                } else if x > 0 {
                    plain(v, e);
                }
            }
            Shape::Ext(j, s2) => {
                skip.push(j);
                let a = self.m.nodes[j].args[0];
                let own = if s2 { Ext::Sign } else { Ext::Zero };
                if self.joinable(a, s2, rules) {
                    stack.push((a, neg, shift, xbits, Some(own)));
                } else {
                    plain(a, own);
                }
            }
        }
    }
}
