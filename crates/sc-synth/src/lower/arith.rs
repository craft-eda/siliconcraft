//! `add` of two operands, `sub` and `neg`, on one Brent-Kung adder.
//!
//! `a - b` is `a + !b + 1` and `neg a` is `0 - a`, so all three are one adder with a carry-in.
//! The adder is the Brent-Kung prefix adder at every width (Brent and Kung, 1982): bit `i` makes a
//! generate `g = a & b` and a propagate `p = a ^ b`, the prefix operator
//! `(g, p) o (g', p') = (g | p & g', p & p')` combines them in an up-sweep tree and a
//! down-sweep, and the sum is `p ^ carry`. A carry-in that is not the constant 0 is one more
//! position below bit 0, with `g` equal to the carry-in and `p = 0`. Only the gates that a
//! sum or a carry-out reads are made, and constants fold, so `neg` and an add of a constant
//! make fewer nodes.
//!
//! The carry into a bit of an adder with `m` positions passes through at most
//! `2 * ceil(log2(m)) - 1` prefix operators.

#![allow(
    clippy::many_single_char_names,
    reason = "literals read best as a, b, c, g, p"
)]

use sc_bit::{BModuleId, Lit};
use sc_core::id::DpRegionId;
use sc_db::{ArithKind, ArithRecord, Role};
use sc_word::{OpId, OpKind};

use super::{Lowerer, ModState, R};

/// What a position of the prefix adder is made from.
#[derive(Copy, Clone, Debug)]
enum Leaf {
    /// Bit `i`: the two operand bits.
    Bit(Lit, Lit),
    /// The carry-in: `g` is the literal and `p` is 0.
    Cin(Lit),
}

/// The Brent-Kung prefix tree over `m` positions: `combs[k]` is the cell `m + k` and combines
/// the cell `hi` (the more significant group) with the cell `lo`. `top[i]` is the cell that
/// holds the prefix of the positions `0..=i`.
#[derive(Debug)]
struct Plan {
    combs: Vec<(usize, usize)>,
    top: Vec<usize>,
}

impl Plan {
    /// The tree over `m` positions: an up-sweep to the groups that end at `2^k - 1`, then a
    /// down-sweep that completes the other positions.
    fn brent_kung(m: usize) -> Plan {
        let mut combs: Vec<(usize, usize)> = Vec::new();
        let mut cur: Vec<usize> = (0..m).collect();
        let mut join = |cur: &mut Vec<usize>, i: usize, d: usize| {
            combs.push((cur[i], cur[i - d]));
            cur[i] = m + combs.len() - 1;
        };
        let mut d = 1;
        while d < m {
            let mut i = 2 * d - 1;
            while i < m {
                join(&mut cur, i, d);
                i += 2 * d;
            }
            d *= 2;
        }
        let mut d = 1;
        while d * 2 < m {
            d *= 2;
        }
        while d >= 1 {
            let mut i = 3 * d - 1;
            while i < m {
                join(&mut cur, i, d);
                i += 2 * d;
            }
            d /= 2;
        }
        Plan { combs, top: cur }
    }
}

/// A prefix tree with the gates made so far.
struct Prefix {
    leaves: Vec<Leaf>,
    plan: Plan,
    g: Vec<Option<Lit>>,
    p: Vec<Option<Lit>>,
}

/// Where the gates go.
#[derive(Copy, Clone)]
struct Site {
    m: BModuleId,
    dp: Option<DpRegionId>,
}

impl Prefix {
    fn new(leaves: Vec<Leaf>) -> Prefix {
        let plan = Plan::brent_kung(leaves.len());
        let cells = leaves.len() + plan.combs.len();
        Prefix {
            leaves,
            plan,
            g: vec![None; cells],
            p: vec![None; cells],
        }
    }

    /// The generate of cell `c`.
    fn generate(&mut self, lw: &mut Lowerer<'_>, s: Site, c: usize) -> R<Lit> {
        if let Some(l) = self.g[c] {
            return Ok(l);
        }
        let l = if c < self.leaves.len() {
            match self.leaves[c] {
                Leaf::Bit(a, b) => lw.and(s.m, a, b, s.dp)?,
                Leaf::Cin(l) => l,
            }
        } else {
            let (hi, lo) = self.plan.combs[c - self.leaves.len()];
            let gh = self.generate(lw, s, hi)?;
            let ph = self.propagate(lw, s, hi)?;
            let gl = self.generate(lw, s, lo)?;
            let t = lw.and(s.m, ph, gl, s.dp)?;
            lw.or(s.m, gh, t, s.dp)?
        };
        self.g[c] = Some(l);
        Ok(l)
    }

    /// The propagate of cell `c`.
    fn propagate(&mut self, lw: &mut Lowerer<'_>, s: Site, c: usize) -> R<Lit> {
        if let Some(l) = self.p[c] {
            return Ok(l);
        }
        let l = if c < self.leaves.len() {
            match self.leaves[c] {
                Leaf::Bit(a, b) => lw.xor(s.m, a, b, s.dp)?,
                Leaf::Cin(_) => Lit::FALSE,
            }
        } else {
            let (hi, lo) = self.plan.combs[c - self.leaves.len()];
            let ph = self.propagate(lw, s, hi)?;
            let pl = self.propagate(lw, s, lo)?;
            lw.and(s.m, ph, pl, s.dp)?
        };
        self.p[c] = Some(l);
        Ok(l)
    }
}

impl Lowerer<'_> {
    /// The leaves of `a + b + cin` and the number of positions below bit 0.
    fn adder_leaves(a: &[Lit], b: &[Lit], cin: Lit) -> (Prefix, usize) {
        let off = usize::from(cin != Lit::FALSE);
        let mut leaves = Vec::with_capacity(a.len() + off);
        if off == 1 {
            leaves.push(Leaf::Cin(cin));
        }
        leaves.extend(a.iter().zip(b).map(|(x, y)| Leaf::Bit(*x, *y)));
        (Prefix::new(leaves), off)
    }

    /// Opens the region of an adder or a carry chain over `a`, `b` and `cin` when the lowering
    /// is asked to mark them: the id of the region, and the gate count to see afterwards
    /// whether it made any.
    pub(crate) fn open_arith(
        &mut self,
        kind: ArithKind,
        m: BModuleId,
        width: usize,
        parent: Option<DpRegionId>,
    ) -> Option<(DpRegionId, u32)> {
        let base = self.arith_base?;
        if !self.adders && kind != ArithKind::ArrayRead {
            return None;
        }
        let id = DpRegionId::new(base + u32::try_from(self.arith_new.len()).ok()?);
        let label = match kind {
            ArithKind::Add => "add",
            ArithKind::CarryOut => "carry",
            ArithKind::ArrayRead => "array",
        };
        let count = self.arith_count.entry((m.raw(), kind)).or_insert(0);
        let name = format!("{}.{label}{count}", self.bit.module_name(m));
        *count += 1;
        self.arith_new.push((
            name,
            ArithRecord {
                kind,
                width: u32::try_from(width).unwrap_or(u32::MAX),
                parent,
            },
        ));
        self.arith_addends.push(Vec::new());
        Some((id, self.bit.node_count()))
    }

    /// Closes the region opened by `open_arith`: sets its roles, or takes it back when the
    /// adder made no gate.
    pub(crate) fn close_arith(
        &mut self,
        open: Option<(DpRegionId, u32)>,
        m: BModuleId,
        roles: Vec<(Role, Lit)>,
    ) {
        let Some((id, before)) = open else { return };
        if self.bit.node_count() == before {
            self.arith_addends.pop();
            if let Some((_, rec)) = self.arith_new.pop()
                && let Some(c) = self.arith_count.get_mut(&(m.raw(), rec.kind))
            {
                *c -= 1;
            }
            return;
        }
        self.bit.set_arith_ports(m, id, roles);
    }

    /// The sum bits of `a + b + cin`, least significant first. With region marking on, the gates
    /// form a region of their own (the region of the op is its parent).
    pub(crate) fn adder(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        b: &[Lit],
        cin: Lit,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let open = self.open_arith(ArithKind::Add, m, a.len(), dp);
        let tag = open.map_or(dp, |(id, _)| Some(id));
        let sum = self.adder_in(m, a, b, cin, tag)?;
        if open.is_some() {
            let mut roles: Vec<(Role, Lit)> = Vec::new();
            for (i, ((x, y), s)) in a.iter().zip(b).zip(&sum).enumerate() {
                let bit = u32::try_from(i).unwrap_or(u32::MAX);
                roles.push((Role::A(bit), *x));
                roles.push((Role::B(bit), *y));
                roles.push((Role::Sum(bit), *s));
            }
            roles.push((Role::Cin, cin));
            // The final adder of an addend tree takes the record and the boundary of the tree.
            let tree = self.pending_tree.take();
            if let Some((_, extra)) = &tree {
                roles.extend(extra.iter().copied());
            }
            let before = self.arith_new.len();
            self.close_arith(open, m, roles);
            if let (Some((addends, _)), Some(slot)) = (tree, self.arith_addends.last_mut())
                && self.arith_new.len() == before
            {
                *slot = addends;
            }
        }
        Ok(sum)
    }

    fn adder_in(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        b: &[Lit],
        cin: Lit,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let s = Site { m, dp };
        let (mut pre, off) = Self::adder_leaves(a, b, cin);
        let mut sum = Vec::with_capacity(a.len());
        for i in 0..a.len() {
            let p = pre.propagate(self, s, i + off)?;
            let carry = if i + off == 0 {
                Lit::FALSE
            } else {
                let top = pre.plan.top[i + off - 1];
                pre.generate(self, s, top)?
            };
            sum.push(self.xor(m, p, carry, dp)?);
        }
        Ok(sum)
    }

    /// The carry-out of `a + b + cin`, with only the gates that it reads. With region marking
    /// on, the gates form a region of their own (the region of the op is its parent).
    pub(crate) fn carry_out(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        b: &[Lit],
        cin: Lit,
        dp: Option<DpRegionId>,
    ) -> R<Lit> {
        if a.is_empty() {
            return Ok(cin);
        }
        let open = self.open_arith(ArithKind::CarryOut, m, a.len(), dp);
        let tag = open.map_or(dp, |(id, _)| Some(id));
        let cout = self.carry_out_in(m, a, b, cin, tag)?;
        if open.is_some() {
            let mut roles: Vec<(Role, Lit)> = Vec::new();
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                let bit = u32::try_from(i).unwrap_or(u32::MAX);
                roles.push((Role::A(bit), *x));
                roles.push((Role::B(bit), *y));
            }
            roles.push((Role::Cin, cin));
            roles.push((Role::Cout, cout));
            self.close_arith(open, m, roles);
        }
        Ok(cout)
    }

    fn carry_out_in(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        b: &[Lit],
        cin: Lit,
        dp: Option<DpRegionId>,
    ) -> R<Lit> {
        let s = Site { m, dp };
        let (mut pre, off) = Self::adder_leaves(a, b, cin);
        let top = pre.plan.top[a.len() + off - 1];
        pre.generate(self, s, top)
    }

    /// `add` of two operands, `sub` and `neg`.
    pub(crate) fn lower_addsub(
        &mut self,
        md: &mut ModState,
        op: OpId,
        kind: OpKind,
    ) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let a = self.operand(md, args[0])?;
        match kind {
            OpKind::Add => {
                let b = self.operand(md, args[1])?;
                self.adder(md.b, &a, &b, Lit::FALSE, dp)
            }
            OpKind::Sub => {
                let b = self.operand(md, args[1])?;
                let nb: Vec<Lit> = b.iter().map(|l| l.not()).collect();
                self.adder(md.b, &a, &nb, Lit::TRUE, dp)
            }
            _ => {
                let na: Vec<Lit> = a.iter().map(|l| l.not()).collect();
                let zero = vec![Lit::FALSE; a.len()];
                self.adder(md.b, &zero, &na, Lit::TRUE, dp)
            }
        }
    }
}
