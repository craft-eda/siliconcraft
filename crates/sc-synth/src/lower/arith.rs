//! `add` of two operands, `sub` and `neg`, on one adder of the architecture of least regret.
//!
//! `a - b` is `a + !b + 1` and `neg a` is `0 - a`, so all three are one adder with a carry-in.
//! The adder is the architecture of least worst-case regret of its width
//! ([`crate::prefix::MINIMAX_ADDERS`]; Brent-Kung with `datapath.default_adder = brent_kung`),
//! built by [`crate::prefix`]: bit `i` makes a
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
use crate::prefix::{AdderArch, GateSink, Prefix, PrefixGraph};

/// The lowering as the gate sink of an adder: its gates, hashed and folded, in a module and
/// region.
struct Site<'l, 'a> {
    lw: &'l mut Lowerer<'a>,
    m: BModuleId,
    dp: Option<DpRegionId>,
}

impl GateSink for Site<'_, '_> {
    type Error = sc_api::diag::Diagnostic;
    fn and(&mut self, a: Lit, b: Lit) -> R<Lit> {
        self.lw.and(self.m, a, b, self.dp)
    }
    fn or(&mut self, a: Lit, b: Lit) -> R<Lit> {
        self.lw.or(self.m, a, b, self.dp)
    }
    fn xor(&mut self, a: Lit, b: Lit) -> R<Lit> {
        self.lw.xor(self.m, a, b, self.dp)
    }
}

impl Lowerer<'_> {
    /// The adder `arch` (Brent-Kung for `None`) of `a + b + cin` and the number of positions
    /// below bit 0.
    fn adder_leaves(a: &[Lit], b: &[Lit], cin: Lit, arch: Option<AdderArch>) -> (Prefix, usize) {
        let (leaves, off) = Prefix::leaves(a, b, cin);
        let graph = match arch {
            Some(arch) => arch.graph(leaves.len()),
            None => PrefixGraph::brent_kung(leaves.len()),
        };
        (Prefix::new(leaves, graph), off)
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
                arch: 0,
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
    /// The architecture the sums of `a + b + cin` are built as: the one of least regret of the
    /// live width, `None` (Brent-Kung) when the knob asks for it.
    fn sum_arch(&self, a: &[Lit], b: &[Lit], cin: Lit) -> Option<AdderArch> {
        self.minimax_adder
            .then(|| AdderArch::minimax_for(crate::adders::live_positions(a, b, cin)))
    }

    pub(crate) fn adder(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        b: &[Lit],
        cin: Lit,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let open = self.open_arith(ArithKind::Add, m, a.len(), dp);
        if open.is_some()
            && let (Some(arch), Some(row)) = (self.sum_arch(a, b, cin), self.arith_new.last_mut())
        {
            row.1.arch = arch.code();
        }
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
        let arch = self.sum_arch(a, b, cin);
        let (mut pre, off) = Self::adder_leaves(a, b, cin, arch);
        pre.sums(&mut Site { lw: self, m, dp }, a.len(), off)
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
        let (mut pre, off) = Self::adder_leaves(a, b, cin, None);
        let top = pre.graph().top[a.len() + off - 1];
        pre.generate(&mut Site { lw: self, m, dp }, top)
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
