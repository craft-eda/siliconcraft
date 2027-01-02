//! `add` of two operands, `sub` and `neg`, on one Brent-Kung adder.
//!
//! `a - b` is `a + !b + 1` and `neg a` is `0 - a`, so all three are one adder with a carry-in.
//! The adder is the Brent-Kung prefix adder at every width (Brent and Kung, 1982), built by
//! [`crate::prefix`]: bit `i` makes a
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

use craft_bit::{BModuleId, Lit};
use craft_core::id::DpRegionId;
use craft_db::{ArithKind, ArithRecord, Role};
use craft_word::{OpId, OpKind};

use super::{Lowerer, ModState, R};
use crate::prefix::{AdderArch, GateSink, Prefix};

/// What the build of a `Sum` region returns: the sum bits, the operand roles and the addends.
pub(crate) struct SumBuilt {
    pub(crate) sum: Vec<Lit>,
    pub(crate) roles: Vec<(Role, Lit)>,
    pub(crate) addends: Vec<craft_db::Addend>,
}

impl SumBuilt {
    /// A sum with no record of addends and no operand roles (a product or a sum that no tree
    /// planned).
    pub(crate) fn plain(sum: Vec<Lit>) -> SumBuilt {
        SumBuilt {
            sum,
            roles: Vec::new(),
            addends: Vec::new(),
        }
    }
}

/// What `open_arith` hands back: the region when it opened, and the gate count before the build.
/// A region whose number does not fit (`SYN0138`) has no id and `unfit` set; it is counted by
/// [`Lowerer::count_unfit`] only if the build made a gate, as a region that opened would have
/// been kept.
#[derive(Clone, Copy)]
pub(crate) struct Open {
    pub(crate) id: Option<DpRegionId>,
    before: u32,
    unfit: bool,
}

impl Open {
    /// No region and nothing to count: the lowering marks no regions at all.
    pub(crate) const fn none() -> Open {
        Open {
            id: None,
            before: 0,
            unfit: false,
        }
    }

    /// The region tag of the gates: the region when open, else the region of the op.
    pub(crate) fn tag(self, dp: Option<DpRegionId>) -> Option<DpRegionId> {
        self.id.or(dp)
    }
}

/// The lowering as the gate sink of an adder: its gates, hashed and folded, in a module and
/// region.
struct Site<'l, 'a> {
    lw: &'l mut Lowerer<'a>,
    m: BModuleId,
    dp: Option<DpRegionId>,
}

impl GateSink for Site<'_, '_> {
    type Error = craft_api::diag::Diagnostic;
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

/// The sum bits of `a + b + cin` as the adder of the table (`AdderArch::CANONICAL`) on any
/// gate sink: the one builder of the final adder of the lowering, which the pass `tree_arrival`
/// calls to close a counter tree it rebuilds.
///
/// # Errors
/// The sink's.
pub(crate) fn table_adder<S: GateSink>(
    s: &mut S,
    a: &[Lit],
    b: &[Lit],
    cin: Lit,
) -> Result<Vec<Lit>, S::Error> {
    let (mut pre, off) = Lowerer::adder_leaves(a, b, cin);
    pre.sums(s, a.len(), off)
}

impl Lowerer<'_> {
    /// One output of a counter of a plan of the record `tree_arrival` (`tdm::gate_counter`, the
    /// one builder of the counters of such a plan), with the gates of the lowering in `m` and
    /// `dp`.
    pub(crate) fn counter_out(
        &mut self,
        m: BModuleId,
        dp: Option<DpRegionId>,
        (half, ins): (bool, [Lit; 3]),
        out: crate::tdm::CounterOut,
    ) -> R<Lit> {
        crate::tdm::gate_counter(&mut Site { lw: self, m, dp }, half, ins, out)
    }

    /// The adder of the table (`AdderArch::CANONICAL`) of `a + b + cin` and the number of positions below bit 0.
    fn adder_leaves(a: &[Lit], b: &[Lit], cin: Lit) -> (Prefix, usize) {
        let (leaves, off) = Prefix::leaves(a, b, cin);
        let graph = Self::adder_graph(leaves.len());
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
    ) -> Open {
        let Some(base) = self.arith_base else {
            return Open::none();
        };
        // The tag of a region is its number plus one and the hash key holds `MAX_TAG`: a region
        // past that is not opened, so the adder is lowered without a mark and no key can panic.
        // The three ways a number does not fit are counted and noted once per run (`SYN0138`).
        // `region_offset` (a test hook) only moves the fit test, never the id.
        let fits = u32::try_from(self.arith_new.len().saturating_add(self.region_offset))
            .ok()
            .and_then(|n| base.checked_add(n))
            .is_some_and(|raw| raw < craft_bit::hash::MAX_TAG);
        if !fits {
            return Open {
                id: None,
                before: self.bit.node_count(),
                unfit: true,
            };
        }
        let id = DpRegionId::new(base + u32::try_from(self.arith_new.len()).unwrap_or(0));
        let label = match kind {
            ArithKind::Add => "add",
            ArithKind::CarryOut => "carry",
            ArithKind::ArrayRead => "array",
            ArithKind::Sum => "sum",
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
                arch: AdderArch::CANONICAL.code(),
            },
        ));
        self.arith_addends.push(Vec::new());
        Open {
            id: Some(id),
            before: self.bit.node_count(),
            unfit: false,
        }
    }

    /// Counts a region that could not open (`SYN0138`) when its build made a gate, the case in
    /// which an open region would have been kept.
    pub(crate) fn count_unfit(&mut self, open: Open) {
        if open.unfit && self.bit.node_count() != open.before {
            self.arith_unopened += 1;
        }
    }

    /// Closes the region opened by `open_arith`: sets its roles, or takes it back when the
    /// adder made no gate.
    pub(crate) fn close_arith(&mut self, open: Open, m: BModuleId, roles: Vec<(Role, Lit)>) {
        let Some(id) = open.id else { return };
        let before = open.before;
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

    /// Builds a multiplier or an add tree as a `Sum` region: `build` makes the partial products,
    /// the counters and the final adder with the tag it is given (the region, or the tag of the
    /// op when no region opens), and returns the sum bits, the operand roles (`FuseA`, `FuseB`)
    /// and the addends of the record. The region gets those roles and the `Sum(i)` roles of the
    /// sum bits; the final adder is an `Add` region inside it. A tree that made no gate opens
    /// none. Operands are lowered before the call, so the region holds only its own gates.
    pub(crate) fn in_sum_region(
        &mut self,
        m: BModuleId,
        width: usize,
        dp: Option<DpRegionId>,
        build: impl FnOnce(&mut Self, Option<DpRegionId>) -> R<SumBuilt>,
    ) -> R<Vec<Lit>> {
        let open = self.open_arith(ArithKind::Sum, m, width, dp);
        let tag = open.tag(dp);
        let made = build(self, tag)?;
        self.count_unfit(open);
        if let Some(id) = open.id {
            let mut roles = made.roles;
            for (i, l) in made.sum.iter().enumerate() {
                roles.push((Role::Sum(u32::try_from(i).unwrap_or(u32::MAX)), *l));
            }
            let slot = self.arith_base.map(|b| (id.raw() - b) as usize);
            self.close_arith(open, m, roles);
            // A region taken back (no gate) has no slot left.
            if let Some(slot) = slot
                && slot < self.arith_new.len()
            {
                self.arith_addends[slot] = made.addends;
            }
        }
        Ok(made.sum)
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
        let tag = open.tag(dp);
        let sum = self.adder_in(m, a, b, cin, tag)?;
        self.count_unfit(open);
        if open.id.is_some() {
            let mut roles: Vec<(Role, Lit)> = Vec::new();
            for (i, ((x, y), s)) in a.iter().zip(b).zip(&sum).enumerate() {
                let bit = u32::try_from(i).unwrap_or(u32::MAX);
                roles.push((Role::A(bit), *x));
                roles.push((Role::B(bit), *y));
                roles.push((Role::Sum(bit), *s));
            }
            roles.push((Role::Cin, cin));
            self.close_arith(open, m, roles);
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
        table_adder(&mut Site { lw: self, m, dp }, a, b, cin)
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
        let tag = open.tag(dp);
        let cout = self.carry_out_in(m, a, b, cin, tag)?;
        self.count_unfit(open);
        if open.id.is_some() {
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
        let (mut pre, off) = Self::adder_leaves(a, b, cin);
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
