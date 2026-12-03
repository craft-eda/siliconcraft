//! Bitwise ops, reductions and the gate helpers every other rule builds on.
//!
//! The helpers fold constants and equal or opposite operands, so a constant or a repeated
//! signal makes no node. They also hash structurally (AIG strashing): an AND or XOR over the
//! same operands, in any order, with the same region tag, is one node per module. Nothing else
//! is simplified; rewriting belongs to the logic optimisation.

#![allow(
    clippy::many_single_char_names,
    reason = "literals and modules read best as a, b, g, l, m, r, s"
)]

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use sc_bit::hash::{Key, tag_of};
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
    /// The region tag that keys the hash table: an arithmetic region stands for the region of
    /// its op, so two adders over the same operands share their gates as they do with no marks
    /// (the first adder keeps the shared gates in its region). An array read stands for itself.
    fn strash_dp(&self, dp: Option<DpRegionId>) -> Option<DpRegionId> {
        let (Some(base), mut at) = (self.arith_base, dp) else {
            return dp;
        };
        // The final adder of a multiplier or add tree sits in its sum region, which sits in the
        // region of the op: follow the parents out of the regions of the lowering.
        while let Some(r) = at.filter(|r| r.raw() >= base) {
            match self.arith_new.get((r.raw() - base) as usize) {
                // The gates of an array read hash within their region: each one is made in it
                // and carries its tag, and none is shared with logic outside it.
                Some((_, rec)) if rec.kind == sc_db::ArithKind::ArrayRead => return at,
                Some((_, rec)) => at = rec.parent,
                None => return None,
            }
        }
        at
    }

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
        let (x, y) = if a <= b { (a, b) } else { (b, a) };
        let key = Key::and(x.raw(), y.raw(), tag_of(self.strash_dp(dp)));
        if let Some(hit) = self.strash.get(&key) {
            return Ok(Lit::from_raw(hit));
        }
        let r = self.bit.and(m, x, y, dp)?;
        let at = 1 + self.level(x).max(self.level(y));
        self.levels.insert(r.node().raw(), at);
        self.strash.insert(key, r.raw());
        Ok(r)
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
        // The node stores uncomplemented fanins; the complements go into the result.
        let (key, flip) = Key::xor(a.raw(), b.raw(), tag_of(self.strash_dp(dp)));
        let node = if let Some(hit) = self.strash.get(&key) {
            Lit::from_raw(hit)
        } else {
            let [x, y] = key.operands().map(Lit::from_raw);
            let r = self.bit.xor(m, x, y, dp)?;
            let at = 2 + self.level(x).max(self.level(y));
            self.levels.insert(r.node().raw(), at);
            self.strash.insert(key, r.raw());
            r
        };
        Ok(if flip { node.not() } else { node })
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

    /// The arrival of a literal, in AIG levels: the depth of the gates the helpers made below
    /// it, an XOR counting two (three ANDs, two levels deep). Inputs, constants and register
    /// outputs arrive at 0. This is the measure of ABC `balance`.
    pub(crate) fn level(&self, l: Lit) -> u32 {
        self.levels.get(&l.node().raw()).copied().unwrap_or(0)
    }

    /// The gate `g` over `items` as a tree that combines the two earliest literals first
    /// (Golumbic 1976): the two with the least [`Lowerer::level`], ties by the literal ID, are
    /// joined and the result goes back into the set. All gates of a tree have the same delay,
    /// so this is the tree of least depth for the arrivals, `max(a, b) + d` at each gate. With
    /// equal arrivals it is the balanced tree of the same depth.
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
                let mut heap: BinaryHeap<Reverse<(u32, u32)>> = items
                    .iter()
                    .map(|l| Reverse((self.level(*l), l.raw())))
                    .collect();
                loop {
                    let Some(Reverse((_, a))) = heap.pop() else {
                        return Ok(g.identity());
                    };
                    let Some(Reverse((_, b))) = heap.pop() else {
                        return Ok(Lit::from_raw(a));
                    };
                    let r = self.gate(g, m, Lit::from_raw(a), Lit::from_raw(b), dp)?;
                    heap.push(Reverse((self.level(r), r.raw())));
                }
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
