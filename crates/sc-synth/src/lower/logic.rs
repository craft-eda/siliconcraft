//! Bitwise ops, reductions and the gate helpers every other rule builds on.
//!
//! The helpers fold constants and equal or opposite operands, so a constant or a repeated
//! signal makes no node. Nothing else is simplified: the same gate twice is two nodes, and the
//! logic optimisation looks for them.

#![allow(
    clippy::many_single_char_names,
    reason = "literals and modules read best as a, b, g, l, m, r, s"
)]

use sc_bit::{BModuleId, Lit};
use sc_core::id::DpRegionId;
use sc_word::{OpId, OpKind};

use super::{Lowerer, ModState, R};

/// The gate a tree is made of.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Gate {
    And,
    Or,
    Xor,
}

impl Gate {
    /// The value of a tree over no operands.
    fn identity(self) -> Lit {
        match self {
            Gate::And => Lit::TRUE,
            Gate::Or | Gate::Xor => Lit::FALSE,
        }
    }
}

impl Lowerer<'_> {
    /// `a & b`.
    pub(crate) fn and(&mut self, m: BModuleId, a: Lit, b: Lit, dp: Option<DpRegionId>) -> R<Lit> {
        if a == Lit::FALSE || b == Lit::FALSE || a == b.not() {
            return Ok(Lit::FALSE);
        }
        if a == Lit::TRUE || a == b {
            return Ok(b);
        }
        if b == Lit::TRUE {
            return Ok(a);
        }
        self.bit.and(m, a, b, dp)
    }

    /// `a | b`, as `!(!a & !b)`.
    pub(crate) fn or(&mut self, m: BModuleId, a: Lit, b: Lit, dp: Option<DpRegionId>) -> R<Lit> {
        Ok(self.and(m, a.not(), b.not(), dp)?.not())
    }

    /// `a ^ b`.
    pub(crate) fn xor(&mut self, m: BModuleId, a: Lit, b: Lit, dp: Option<DpRegionId>) -> R<Lit> {
        if a == b {
            return Ok(Lit::FALSE);
        }
        if a == b.not() {
            return Ok(Lit::TRUE);
        }
        if a == Lit::FALSE {
            return Ok(b);
        }
        if b == Lit::FALSE {
            return Ok(a);
        }
        if a == Lit::TRUE {
            return Ok(b.not());
        }
        if b == Lit::TRUE {
            return Ok(a.not());
        }
        self.bit.xor(m, a, b, dp)
    }

    /// `s ? t : f`, as `(s & t) | (!s & f)`.
    pub(crate) fn mux(
        &mut self,
        m: BModuleId,
        s: Lit,
        t: Lit,
        f: Lit,
        dp: Option<DpRegionId>,
    ) -> R<Lit> {
        if s == Lit::TRUE || t == f {
            return Ok(t);
        }
        if s == Lit::FALSE {
            return Ok(f);
        }
        let on = self.and(m, s, t, dp)?;
        let off = self.and(m, s.not(), f, dp)?;
        self.or(m, on, off, dp)
    }

    fn gate(&mut self, g: Gate, m: BModuleId, a: Lit, b: Lit, dp: Option<DpRegionId>) -> R<Lit> {
        match g {
            Gate::And => self.and(m, a, b, dp),
            Gate::Or => self.or(m, a, b, dp),
            Gate::Xor => self.xor(m, a, b, dp),
        }
    }

    /// The gate `g` over `items` as a balanced tree: the list is cut in the middle, the
    /// first half is the smaller one, and the depth is the base-2 logarithm of the length,
    /// rounded up.
    pub(crate) fn tree(
        &mut self,
        g: Gate,
        m: BModuleId,
        items: &[Lit],
        dp: Option<DpRegionId>,
    ) -> R<Lit> {
        match items {
            [] => Ok(g.identity()),
            [x] => Ok(*x),
            _ => {
                let (l, r) = items.split_at(items.len() / 2);
                let a = self.tree(g, m, l, dp)?;
                let b = self.tree(g, m, r, dp)?;
                self.gate(g, m, a, b, dp)
            }
        }
    }

    /// `and`, `or` and `xor` of any number of operands, `not`, and the three reductions.
    pub(crate) fn lower_logic(
        &mut self,
        md: &mut ModState,
        op: OpId,
        kind: OpKind,
    ) -> R<Vec<sc_bit::Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let mut ops = Vec::with_capacity(args.len());
        for a in &args {
            ops.push(self.operand(md, *a)?);
        }
        let g = match kind {
            OpKind::And | OpKind::AndR => Gate::And,
            OpKind::Or | OpKind::OrR => Gate::Or,
            _ => Gate::Xor,
        };
        match kind {
            OpKind::Not => Ok(ops[0].iter().map(|l| l.not()).collect()),
            OpKind::AndR | OpKind::OrR | OpKind::XorR => Ok(vec![self.tree(g, md.b, &ops[0], dp)?]),
            _ => {
                let width = ops[0].len();
                let mut out = Vec::with_capacity(width);
                let mut column = Vec::with_capacity(ops.len());
                for k in 0..width {
                    column.clear();
                    column.extend(ops.iter().map(|o| o[k]));
                    out.push(self.tree(g, md.b, &column, dp)?);
                }
                Ok(out)
            }
        }
    }
}
