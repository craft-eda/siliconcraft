//! `sroa`: the registers of array type, split into one register per element.
//!
//! The pass runs after `memory_map` (no `memory`, `read_port` or `write_port`) and leaves the
//! form that `expand_array_get` reads (`Stage::Sroa`): no `reg` of array type, no
//! `array_inject`, an array value made by `array_create`, a constant of array type or `bitcast`
//! of an integer, and read by `array_get` only. Nothing in it is a choice: every op is one rule
//! and the whole pass is its own mechanical form. It refines no free value, so it writes no
//! record.
//!
//! A web is a set of array values that one op connects (`mux`, `freeze`, `array_inject`,
//! `bitcast`, the data, the reset value and the output of a `reg`). A web that holds only
//! `array_create`, constants, `bitcast` of integers and their reads is left as it is (the
//! pass does nothing to a design that is in the stage already). For each other web the pass
//! reads the elements of every array value in the order of their producers, from the output of
//! each element register:
//!
//! - an array `reg` of `N` elements of `W` bits is `N` registers of `W` bits, named by
//!   `array_element_name` (`mem[0:15][7:0]` gives `mem[0][7:0]` for element 0), with the clock, the enable, the reset signal and the keep flag of
//!   the register, the reset value cut into the rows, and the region tag;
//! - `array_inject(a, i, v)` is, for element `k`, `mux(eq(i, k), v_k, a_k)`; an index that is a
//!   constant changes one element, an element no index of that width reaches is `a_k`;
//! - `v_k` is `v` unless `v` reads `array_get(a, i)`, the element of the array the inject
//!   changes, at the same index value: the read is `a_k` in row `k` (the cone is cloned per row
//!   through bit moves (`extract`, `concat`) and masked bitwise ops (`and`, `or`, `xor`,
//!   `not`) only, which is the merge of a masked write; any other use of the read stays one
//!   shared read). The substitution is exact for any cone, the restriction is its cost;
//! - `mux`, `freeze` and `bitcast` are one op per element; `bitcast` of an array to an integer
//!   is the `concat` of its elements;
//! - every other read, `array_get(a, i)`, is `array_get(array_create(a_0 .. a_{N-1}), i)` with
//!   the anchor and the region tag of the read, shared by every row that needs it; a constant
//!   index below `N` is the element itself, one at or above it stays the read (a free value);
//! - an `undef` has one use (`WRD0141`) and is one choice for each op and step, so no value of
//!   a plan reads it twice. One that only ops that go read (the write data of an inject, or an
//!   operand of the cloned cone whose readers are the inject and cloned ops that go) of an
//!   inject whose index is not a constant is copied for each row, with the region tag of the
//!   source op and its anchor with the leaf `Pad(d)` (`d` the number of the copy among the
//!   copies of that source in the module; a key is unique, `WRD0157`): the inject writes one
//!   row, so the rows read the write data under disjoint conditions and a copy for each is the
//!   same choice. Every other read of an `undef` is read through the one `freeze` of the module
//!   for that `undef`: the index of an inject, the select of an array `mux`, the source of a
//!   `bitcast` to an array, an element of an `array_create`, the clock, enable and reset signal
//!   of an array register (read by all element registers), a row value at a constant index (read
//!   by the register and by every other reader of the inject result), and an operand of a cloned
//!   op that stays because something else reads it (the op that stays reads the `freeze` too,
//!   so it and its clones see one value).
//!
//! The webs are planned in parallel (one task for each web, costed by its bits); the plans are
//! applied in module and web order by the serial part, which only adds the ops of the plans
//! (linear in the ops added, as the splice of `expand_array_get`), then one `replace_uses_map`,
//! `kill_unread_among` and reorder of each module. The seeds are one scan of each module, in
//! parallel across modules. Peak memory is the plans of a run: the ops of the output.
//!
//! The self-check (`SroaRefinement`, `row_check.rs`) is the row check: it proves each next
//! state and each replaced read with the equivalence checker and carries the rest by
//! structure. Input and output are checked against the stages with `check_stage`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::id::DpRegionId;
use sc_kernel::{Env, try_map_costed};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{
    Anchor, Bits, Leaf, OpId, OpKind, OpSpec, Pred, Reset, ResetKind, Stage, Ty, ValueId,
    ValueRank, WModuleId, WordIr, array_element_name, check_stage,
};

use crate::codes::{SYN1710, SYN1711};
use crate::rewrite::resolve_chains;
use crate::word::WordSubject;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SroaFault {
    /// The element registers do not carry the keep flag.
    DropKeep,
    /// The ops and registers made for an op do not carry its region tag.
    DropTag,
    /// A read that the pass rebuilds does not carry the anchor of the read.
    DropAnchor,
    /// The data of row `k` of a register is the data of row `N - 1 - k`.
    SwapRows,
    /// A read of the array that an inject changes is not substituted by its element.
    SkipSubst,
    /// Any read at the index of an inject is substituted by the element of the array of the
    /// inject, whatever array it reads.
    SubstAnyArray,
    /// An `undef` is copied for each row even when an op that survives reads it (or a clone of
    /// the op that reads it).
    CopySurvivor,
    /// The index of an inject, when it is an `undef`, is copied for each row, not read through
    /// one `freeze`.
    MisplacedCopy,
}

impl SroaFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [SroaFault] = &[
        SroaFault::DropKeep,
        SroaFault::DropTag,
        SroaFault::DropAnchor,
        SroaFault::SwapRows,
        SroaFault::SkipSubst,
        SroaFault::SubstAnyArray,
        SroaFault::CopySurvivor,
        SroaFault::MisplacedCopy,
    ];

    /// The name after `sroa.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            SroaFault::DropKeep => "drop_keep",
            SroaFault::DropTag => "drop_tag",
            SroaFault::DropAnchor => "drop_anchor",
            SroaFault::SwapRows => "swap_rows",
            SroaFault::SkipSubst => "skip_subst",
            SroaFault::SubstAnyArray => "subst_any_array",
            SroaFault::CopySurvivor => "copy_survivor",
            SroaFault::MisplacedCopy => "misplaced_copy",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<SroaFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the pass does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SroaCfg {
    /// A fault for the tests.
    pub fault: Option<SroaFault>,
    /// Keep what the row check needs.
    pub evidence: bool,
}

/// A value in a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ref {
    /// A value of the module that exists.
    Old(ValueId),
    /// The result of step `i` of the plan.
    New(u32),
    /// The output of the element register `(r, k)`: row `k` of register `r` of the plan.
    Q(u32, u32),
}

/// What a step makes.
#[derive(Clone, Debug)]
pub enum Make {
    /// A constant.
    Const(Bits),
    /// A compare.
    Icmp(Pred, Ref, Ref),
    /// `width` bits from bit `low`.
    Extract(Ref, u32, u32),
    /// An op of a plain operand list.
    Nary(OpKind, Vec<Ref>),
    /// `sel ? t : f`.
    Mux(Ref, Ref, Ref),
    /// A `freeze`.
    Freeze(Ref),
    /// An array of the elements.
    ArrayCreate(Vec<Ref>),
    /// An element of an array.
    ArrayGet(Ref, Ref),
    /// A free value of this width: the copy of the `undef` `.1` for one row. The anchor of the
    /// step is the one of the source; its leaf `Pad(d)` is numbered when the plan is applied,
    /// in module order, so two webs never make one key.
    Undef(u32, ValueId),
    /// The one `freeze` of the `undef` that the module has (made by the first web that asks).
    FreezeUndef(ValueId),
}

/// One op that a plan adds.
#[derive(Clone, Debug)]
pub struct Step {
    /// What it makes.
    pub make: Make,
    /// Its region tag.
    pub tag: Option<DpRegionId>,
    /// Its anchor.
    pub anchor: Option<Anchor>,
}

/// The element registers of one array register.
#[derive(Clone, Debug)]
pub struct RegPlan {
    /// The array register.
    pub old: OpId,
    /// The elements and their width.
    pub n: u32,
    /// The width of an element.
    pub w: u32,
    /// The name of the array register.
    pub name: String,
    /// The name of the register of each element.
    pub names: Vec<String>,
    /// The clock.
    pub clk: Ref,
    /// The enable.
    pub en: Option<Ref>,
    /// The reset kind and signal.
    pub reset: Option<(ResetKind, Ref)>,
    /// The keep flag.
    pub keep: bool,
    /// The region tag.
    pub tag: Option<DpRegionId>,
    /// The data of each element.
    pub d: Vec<Ref>,
    /// The reset value of each element.
    pub rv: Option<Vec<Ref>>,
}

/// What the pass counted in one run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SroaCounts {
    /// The webs that were split.
    pub webs: u32,
    /// The registers of array type that became element registers.
    pub regs: u32,
    /// The element registers made.
    pub rows: u32,
    /// The reads that took the element of an inject (substituted).
    pub substituted: u32,
    /// The reads of an array that is rebuilt from its elements.
    pub reads: u32,
}

/// The plan of one web.
#[derive(Clone, Debug)]
pub struct WebPlan {
    /// The module.
    pub module: WModuleId,
    /// The ops that the plan adds, in order.
    pub steps: Vec<Step>,
    /// The element registers.
    pub regs: Vec<RegPlan>,
    /// The values that are replaced, each by a value of the plan.
    pub replace: Vec<(ValueId, Ref)>,
    /// The ops of the web, which go when nothing reads them.
    pub kill: Vec<OpId>,
    /// Each `undef` that a row reads, and the step of its copy for that row.
    pub copies: Vec<(ValueId, u32)>,
    /// The operands of ops that stay, which read a value of the plan in place of the `undef`
    /// they read: the op, the operand and its new value.
    pub rewire: Vec<(OpId, u32, Ref)>,
    /// The counts.
    pub counts: SroaCounts,
}

/// The ops of one web, read from a module.
#[derive(Clone, Debug)]
pub struct WebSeed {
    /// The module.
    pub module: WModuleId,
    /// The module name.
    pub name: String,
    /// The ops that make or read an array value of the web, in module order.
    pub ops: Vec<OpId>,
    /// The bits of the array values: the cost of the plan.
    pub cost: u64,
    /// How often each value of the module is read.
    pub uses: Arc<Uses>,
}

/// How often each value of a module is read, one count for each result value (a dense local
/// index, built once for the module and shared by its webs).
pub struct Uses {
    rank: ValueRank,
    count: Vec<u32>,
}

impl Uses {
    /// The counts of the values that `ops` (the ops of one module) make.
    pub(crate) fn of(ir: &WordIr, ops: &[OpId]) -> Uses {
        let rank = ValueRank::of_results(ir, ops);
        let mut count = vec![0u32; rank.len()];
        for op in ops {
            for a in ir.op_args(*op) {
                if let Some(r) = rank.rank(a.raw()) {
                    count[r as usize] = count[r as usize].saturating_add(1);
                }
            }
        }
        Uses { rank, count }
    }

    /// The dense index of the value `v` among the values counted, none for another value.
    pub(crate) fn index(&self, v: ValueId) -> Option<usize> {
        self.rank.rank(v.raw()).map(|r| r as usize)
    }

    /// The number of values counted.
    pub(crate) fn len(&self) -> usize {
        self.count.len()
    }

    /// The number of operand slots that read `v`.
    pub(crate) fn of_value(&self, v: ValueId) -> u32 {
        self.rank
            .rank(v.raw())
            .map_or(0, |r| self.count[r as usize])
    }
}

impl std::fmt::Debug for Uses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Uses({} values)", self.count.len())
    }
}

/// The op kinds the substitution clones: bit moves and masked bitwise ops.
fn clonable(k: OpKind) -> bool {
    matches!(
        k,
        OpKind::Extract | OpKind::Concat | OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Not
    )
}

/// Whether the op kind changes an array: the webs with such an op are split.
fn splits(ir: &WordIr, op: OpId) -> bool {
    match ir.op_kind(op) {
        OpKind::Reg | OpKind::Mux | OpKind::Freeze | OpKind::ArrayInject => true,
        OpKind::Bitcast => ir.op_args(op).iter().any(|a| ir.value_ty(*a).is_array()),
        _ => false,
    }
}

/// A union-find over the array values of a module.
#[derive(Default)]
struct Webs {
    at: BTreeMap<u32, usize>,
    parent: Vec<usize>,
}

impl Webs {
    fn id(&mut self, v: ValueId) -> usize {
        if let Some(i) = self.at.get(&v.raw()) {
            return *i;
        }
        let i = self.parent.len();
        self.parent.push(i);
        self.at.insert(v.raw(), i);
        i
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            // The lower index stays the root, so the order of the webs is the module's.
            let (lo, hi) = (ra.min(rb), ra.max(rb));
            self.parent[hi] = lo;
        }
    }
}

/// The webs of module `m` that the pass splits, in the order of their first op. One scan.
#[must_use]
pub fn scan_module(ir: &WordIr, m: WModuleId) -> Vec<WebSeed> {
    let ops = ir.ops_of(m);
    let mut webs = Webs::default();
    // The arrays an op touches, in operand order after the results.
    let mut touched: Vec<(OpId, Vec<ValueId>)> = Vec::new();
    for op in &ops {
        let mut arrays: Vec<ValueId> = ir
            .op_results(*op)
            .map(ValueId::new)
            .filter(|v| ir.value_ty(*v).is_array())
            .collect();
        arrays.extend(
            ir.op_args(*op)
                .into_iter()
                .filter(|v| ir.value_ty(*v).is_array()),
        );
        if arrays.is_empty() {
            continue;
        }
        let first = webs.id(arrays[0]);
        for a in &arrays[1..] {
            let j = webs.id(*a);
            webs.union(first, j);
        }
        touched.push((*op, arrays));
    }
    let mut by_root: BTreeMap<usize, (Vec<OpId>, bool, u64)> = BTreeMap::new();
    for (op, arrays) in &touched {
        let i = webs.id(arrays[0]);
        let root = webs.find(i);
        let e = by_root.entry(root).or_insert((Vec::new(), false, 0));
        e.0.push(*op);
        e.1 |= splits(ir, *op);
        e.2 += arrays
            .iter()
            .map(|v| u64::from(ir.value_ty(*v).bits()))
            .sum::<u64>();
    }
    let name = ir.module_name(m).to_owned();
    // The counts are one pass over the module, made only for a module that has a web to split.
    let uses = Arc::new(if by_root.values().any(|(_, dirty, _)| *dirty) {
        Uses::of(ir, &ops)
    } else {
        Uses::of(ir, &[])
    });
    let mut found: Vec<(usize, WebSeed)> = by_root
        .into_iter()
        .filter(|(_, (_, dirty, _))| *dirty)
        .map(|(root, (ops, _, cost))| {
            (
                root,
                WebSeed {
                    module: m,
                    name: name.clone(),
                    ops,
                    cost: cost.max(1),
                    uses: Arc::clone(&uses),
                },
            )
        })
        .collect();
    found.sort_by_key(|(root, _)| *root);
    found.into_iter().map(|(_, w)| w).collect()
}

/// The element count and width of an array value.
fn shape(ir: &WordIr, v: ValueId) -> (u32, u32) {
    match ir.value_ty(v) {
        Ty::Array { len, elem } => (len, elem),
        Ty::Int(w) => (1, w),
    }
}

/// The value of a constant index when it fits 64 bits.
fn const_index(ir: &WordIr, idx: ValueId) -> Option<u64> {
    let op = ir.value_op(idx);
    if ir.op_kind(op) != OpKind::Const {
        return None;
    }
    let b = ir.const_bits(op);
    let w = b.words();
    w.iter().skip(2).all(|x| *x == 0).then(|| {
        u64::from(w.first().copied().unwrap_or(0)) | u64::from(w.get(1).copied().unwrap_or(0)) << 32
    })
}

/// The `w` bits from bit `lo` of `bits`.
pub(crate) fn slice(bits: &Bits, lo: u32, w: u32) -> Result<Bits, Diagnostic> {
    let mut words = vec![0u32; (w as usize).div_ceil(32)];
    for i in 0..w {
        if bits.bit(lo + i) {
            words[(i / 32) as usize] |= 1 << (i % 32);
        }
    }
    Bits::from_words(w, &words)
}

/// The planner of one web.
struct Planner<'a> {
    ir: &'a WordIr,
    seed: &'a WebSeed,
    cfg: SroaCfg,
    steps: Vec<Step>,
    elems: BTreeMap<u32, Vec<Ref>>,
    konsts: BTreeMap<(u32, u64), Ref>,
    eqs: BTreeMap<(u32, u64, Option<u32>), Ref>,
    created: BTreeMap<(u32, Option<u32>), Ref>,
    whole: BTreeMap<(u32, Option<u32>), Ref>,
    regs: Vec<RegPlan>,
    reg_of: BTreeMap<u32, u32>,
    replace: Vec<(ValueId, Ref)>,
    extra: Vec<OpId>,
    copies: Vec<(ValueId, u32)>,
    frozen: BTreeMap<u32, Ref>,
    rewire: Vec<(OpId, u32, Ref)>,
    rewired: BTreeSet<(OpId, u32)>,
    counts: SroaCounts,
}

/// What the rows of one inject share: whether it changes several rows, and which ops are gone
/// once the pass has run.
struct RowCtx {
    /// The inject changes every row an index reaches (its index is not a constant).
    many: bool,
    /// The inject and the ops of its cone that no op outside the clones reads: they go.
    dead: BTreeSet<OpId>,
    /// The operand slots that the ops of `dead` read, for each value (raw).
    inner: BTreeMap<u32, u32>,
}

impl Planner<'_> {
    fn tag(&self, op: OpId) -> Option<DpRegionId> {
        if self.cfg.fault == Some(SroaFault::DropTag) {
            None
        } else {
            self.ir.op_dp_region(op)
        }
    }

    fn push(&mut self, make: Make, tag: Option<DpRegionId>, anchor: Option<Anchor>) -> Ref {
        let at = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        self.steps.push(Step { make, tag, anchor });
        Ref::New(at)
    }

    /// `v` as an operand of one row of an inject that changes several rows: a copy of it for the
    /// row when it is an `undef` that only ops that go read (the inject and the clones of its
    /// cone: one row is written, so the rows read it under disjoint conditions and a copy for
    /// each is the same choice), with the region tag of the source op and its anchor (the leaf
    /// `Pad(d)` is numbered when the plan is applied); else `v` itself.
    fn for_row(&mut self, v: ValueId) -> Ref {
        let op = self.ir.value_op(v);
        if self.ir.op_kind(op) != OpKind::Undef {
            return Ref::Old(v);
        }
        let tag = self.tag(op);
        let anchor = self.ir.op_anchor(op);
        let r = self.push(Make::Undef(self.ir.value_width(v), v), tag, anchor);
        if let Ref::New(at) = r {
            self.copies.push((v, at));
        }
        // The source op goes when no row reads it any more.
        self.extra.push(op);
        r
    }

    /// `v` as an operand that several readers read as one choice: one `freeze` of it when it is
    /// an `undef` (which keeps its one use), else `v` itself. The `freeze` is the one of the
    /// module: another web that asks for the same `undef` gets it too.
    fn for_all_rows(&mut self, v: ValueId) -> Ref {
        let op = self.ir.value_op(v);
        if self.ir.op_kind(op) != OpKind::Undef {
            return Ref::Old(v);
        }
        if let Some(r) = self.frozen.get(&v.raw()) {
            return *r;
        }
        let tag = self.tag(op);
        let r = self.push(Make::FreezeUndef(v), tag, None);
        self.frozen.insert(v.raw(), r);
        r
    }

    /// `y` as an operand of the clone of `reader` (an op of the inject or of its cone) in a row.
    /// An `undef` that every reader of goes is copied for the row (an inject that changes
    /// several rows); any other is read through one `freeze` that the op `reader` reads too when
    /// it stays, so that the op that stays and the clones see one choice.
    fn operand(&mut self, ctx: &RowCtx, reader: OpId, y: ValueId) -> Ref {
        if self.ir.op_kind(self.ir.value_op(y)) != OpKind::Undef {
            return Ref::Old(y);
        }
        let gone = self.seed.uses.of_value(y) == ctx.inner.get(&y.raw()).copied().unwrap_or(0);
        if ctx.many && (gone || self.cfg.fault == Some(SroaFault::CopySurvivor)) {
            return self.for_row(y);
        }
        let r = self.for_all_rows(y);
        if !ctx.dead.contains(&reader)
            && let Some(slot) = self.ir.op_args(reader).iter().position(|a| *a == y)
        {
            let slot = u32::try_from(slot).unwrap_or(u32::MAX);
            if self.rewired.insert((reader, slot)) {
                self.rewire.push((reader, slot, r));
            }
        }
        r
    }

    fn unreadable(&self, op: OpId, why: &str) -> Diagnostic {
        Diagnostic::new(
            SYN1711,
            format!(
                "module {}: {op} ({}): {why}",
                self.seed.name,
                self.ir.op_kind(op).name()
            ),
        )
    }

    /// The elements of array value `v`, which the order has made.
    fn row(&self, op: OpId, v: ValueId) -> Result<&Vec<Ref>, Diagnostic> {
        self.elems
            .get(&v.raw())
            .ok_or_else(|| self.unreadable(op, "an operand array is made after its reader"))
    }

    /// The constant `k` of width `iw`, one for each pair.
    fn konst(&mut self, iw: u32, k: u64) -> Result<Ref, Diagnostic> {
        if let Some(r) = self.konsts.get(&(iw, k)) {
            return Ok(*r);
        }
        let r = self.push(Make::Const(Bits::from_u64(iw, k)?), None, None);
        self.konsts.insert((iw, k), r);
        Ok(r)
    }

    /// `eq(i, k)` for index value `i` of `iw` bits, one for each pair.
    fn hit(
        &mut self,
        i: ValueId,
        iw: u32,
        k: u64,
        tag: Option<DpRegionId>,
    ) -> Result<Ref, Diagnostic> {
        let key = (i.raw(), k, tag.map(DpRegionId::raw));
        if let Some(r) = self.eqs.get(&key) {
            return Ok(*r);
        }
        let kk = self.konst(iw, k)?;
        let ii = if self.cfg.fault == Some(SroaFault::MisplacedCopy) {
            self.for_row(i)
        } else {
            self.for_all_rows(i)
        };
        let r = self.push(Make::Icmp(Pred::Eq, ii, kk), tag, None);
        self.eqs.insert(key, r);
        Ok(r)
    }

    /// The bits of array value `v` as one integer: its elements joined, element 0 lowest.
    fn whole(&mut self, op: OpId, v: ValueId, tag: Option<DpRegionId>) -> Result<Ref, Diagnostic> {
        let key = (v.raw(), tag.map(DpRegionId::raw));
        if let Some(r) = self.whole.get(&key) {
            return Ok(*r);
        }
        let elems = self.row(op, v)?.clone();
        let r = if elems.len() == 1 {
            elems[0]
        } else {
            let rev: Vec<Ref> = elems.iter().rev().copied().collect();
            self.push(Make::Nary(OpKind::Concat, rev), tag, None)
        };
        self.whole.insert(key, r);
        Ok(r)
    }

    /// `array_create` of the elements of `v`, one for each array.
    fn created(
        &mut self,
        op: OpId,
        v: ValueId,
        tag: Option<DpRegionId>,
    ) -> Result<Ref, Diagnostic> {
        let key = (v.raw(), tag.map(DpRegionId::raw));
        if let Some(r) = self.created.get(&key) {
            return Ok(*r);
        }
        let elems = self.row(op, v)?.clone();
        let r = self.push(Make::ArrayCreate(elems), tag, None);
        self.created.insert(key, r);
        Ok(r)
    }

    /// The array values that the producer of `op` needs read first.
    fn needs(&self, op: OpId) -> Vec<ValueId> {
        let args = self.ir.op_args(op);
        match self.ir.op_kind(op) {
            OpKind::Mux => vec![args[1], args[2]],
            OpKind::Freeze | OpKind::ArrayInject => vec![args[0]],
            OpKind::Bitcast if self.ir.value_ty(args[0]).is_array() => vec![args[0]],
            _ => Vec::new(),
        }
    }

    /// The array-making ops of the web in an order in which an operand array comes first.
    fn order(&self) -> Result<Vec<OpId>, Diagnostic> {
        let makers: Vec<OpId> = self
            .seed
            .ops
            .iter()
            .copied()
            .filter(|o| {
                self.ir
                    .op_results(*o)
                    .any(|v| self.ir.value_ty(ValueId::new(v)).is_array())
            })
            .collect();
        let in_web: BTreeSet<OpId> = makers.iter().copied().collect();
        let mut state: BTreeMap<OpId, u8> = BTreeMap::new();
        let mut out = Vec::with_capacity(makers.len());
        for root in &makers {
            if state.contains_key(root) {
                continue;
            }
            let mut stack: Vec<(OpId, bool)> = vec![(*root, false)];
            while let Some((op, done)) = stack.pop() {
                if done {
                    state.insert(op, 2);
                    out.push(op);
                    continue;
                }
                match state.get(&op) {
                    Some(2) => continue,
                    Some(1) => {
                        return Err(self.unreadable(op, "the array values form a loop"));
                    }
                    _ => {}
                }
                state.insert(op, 1);
                stack.push((op, true));
                for need in self.needs(op) {
                    let src = self.ir.value_op(need);
                    if in_web.contains(&src) && state.get(&src) != Some(&2) {
                        stack.push((src, false));
                    }
                }
            }
        }
        Ok(out)
    }

    /// The registers first: their outputs are the sources of every other array value.
    fn make_regs(&mut self) -> Result<(), Diagnostic> {
        let ops: Vec<OpId> = self.seed.ops.clone();
        for op in ops {
            if self.ir.op_kind(op) != OpKind::Reg {
                continue;
            }
            let q = ValueId::new(self.ir.op_results(op).start);
            if !self.ir.value_ty(q).is_array() {
                continue;
            }
            let (n, w) = shape(self.ir, q);
            let name = self
                .ir
                .str(sc_word::StrId::new(self.ir.op_attr(op)[1]))
                .to_owned();
            let mut names = Vec::with_capacity(n as usize);
            for k in 0..n {
                let Some(e) = array_element_name(&name, n, w, k) else {
                    return Err(Diagnostic::new(
                        SYN1710,
                        format!(
                            "module {}: {op} (reg {name:?}) of {n} elements of {w} bits has no name for element {k}: the name must name all {} bits",
                            self.seed.name,
                            u64::from(n) * u64::from(w),
                        ),
                    ));
                };
                names.push(e);
            }
            let shape_of = self.ir.reg_shape(op).ok_or_else(|| {
                self.unreadable(op, "the register has a shape the verifier refuses")
            })?;
            let args = self.ir.op_args(op);
            // The element registers read these signals together: a free one is one `freeze`.
            let clk = self.for_all_rows(args[0]);
            let en = shape_of.enable.then(|| self.for_all_rows(args[2]));
            let at = 2 + usize::from(shape_of.enable);
            let reset = shape_of.reset.map(|k| (k, self.for_all_rows(args[at])));
            let idx = u32::try_from(self.regs.len()).unwrap_or(u32::MAX);
            self.reg_of.insert(q.raw(), idx);
            self.elems
                .insert(q.raw(), (0..n).map(|k| Ref::Q(idx, k)).collect());
            let tag = self.tag(op);
            self.regs.push(RegPlan {
                old: op,
                n,
                w,
                name,
                names,
                clk,
                en,
                reset,
                keep: self.ir.op_keep(op) && self.cfg.fault != Some(SroaFault::DropKeep),
                tag,
                d: Vec::new(),
                rv: None,
            });
            self.counts.regs += 1;
            self.counts.rows += n;
        }
        Ok(())
    }

    /// The elements of the result of `op`.
    #[allow(
        clippy::many_single_char_names,
        reason = "n elements of w bits, t and f the arms, a the operand"
    )]
    fn produce(&mut self, op: OpId) -> Result<(), Diagnostic> {
        let ir = self.ir;
        let res = ValueId::new(ir.op_results(op).start);
        if self.elems.contains_key(&res.raw()) {
            return Ok(());
        }
        let (n, w) = shape(ir, res);
        let args = ir.op_args(op);
        let tag = self.tag(op);
        let rows: Vec<Ref> = match ir.op_kind(op) {
            OpKind::ArrayCreate => args.iter().map(|a| self.for_all_rows(*a)).collect(),
            OpKind::Const => {
                let bits = ir.const_bits(op);
                let mut v = Vec::with_capacity(n as usize);
                for k in 0..n {
                    v.push(self.push(Make::Const(slice(&bits, k * w, w)?), None, None));
                }
                v
            }
            OpKind::Bitcast => {
                if ir.value_ty(args[0]).is_array() {
                    let (sn, sw) = shape(ir, args[0]);
                    if (sn, sw) == (n, w) {
                        self.row(op, args[0])?.clone()
                    } else {
                        let x = self.whole(op, args[0], tag)?;
                        let mut v = Vec::with_capacity(n as usize);
                        for k in 0..n {
                            v.push(self.push(Make::Extract(x, k * w, w), tag, None));
                        }
                        v
                    }
                } else {
                    let x = self.for_all_rows(args[0]);
                    let mut v = Vec::with_capacity(n as usize);
                    for k in 0..n {
                        v.push(self.push(Make::Extract(x, k * w, w), tag, None));
                    }
                    v
                }
            }
            OpKind::Mux => {
                let t = self.row(op, args[1])?.clone();
                let f = self.row(op, args[2])?.clone();
                let sel = self.for_all_rows(args[0]);
                let mut v = Vec::with_capacity(n as usize);
                for k in 0..n as usize {
                    v.push(self.push(Make::Mux(sel, t[k], f[k]), tag, None));
                }
                v
            }
            OpKind::Freeze => {
                let a = self.row(op, args[0])?.clone();
                a.iter()
                    .map(|e| self.push(Make::Freeze(*e), tag, None))
                    .collect()
            }
            OpKind::ArrayInject => self.inject(op, args[0], args[1], args[2], n, tag)?,
            // A register: its elements are the register outputs, made first.
            OpKind::Reg => return Ok(()),
            _ => return Err(self.unreadable(op, "an array made by an op the pass does not read")),
        };
        self.elems.insert(res.raw(), rows);
        Ok(())
    }

    /// The elements of `array_inject(a, i, v)`.
    fn inject(
        &mut self,
        op: OpId,
        a: ValueId,
        i: ValueId,
        v: ValueId,
        n: u32,
        tag: Option<DpRegionId>,
    ) -> Result<Vec<Ref>, Diagnostic> {
        let base = self.row(op, a)?.clone();
        let iw = self.ir.value_width(i);
        let cone = self.cone(v, a, i);
        let constant = const_index(self.ir, i);
        let ctx = self.row_ctx(&cone, op, constant.is_none());
        let mut out = base.clone();
        for k in 0..n {
            let reach = iw >= 32 || u64::from(k) < 1u64 << iw;
            if !reach {
                continue;
            }
            if let Some(c) = constant
                && c != u64::from(k)
            {
                continue;
            }
            let vk = self.row_value(&cone, v, &base, k, (op, &ctx));
            out[k as usize] = if constant.is_some() {
                vk
            } else {
                let hit = self.hit(i, iw, u64::from(k), tag)?;
                self.push(Make::Mux(hit, vk, base[k as usize]), tag, None)
            };
        }
        Ok(out)
    }

    /// The nodes of the cone of `v` that read `array_get(a, i)`, children first. Empty when
    /// the cone holds no such read, or reaches it only through an op that is not cloned.
    fn cone(&self, v: ValueId, a: ValueId, i: ValueId) -> Vec<ValueId> {
        if self.cfg.fault == Some(SroaFault::SkipSubst) {
            return Vec::new();
        }
        let ir = self.ir;
        let is_read = |x: ValueId| {
            let op = ir.value_op(x);
            let args = ir.op_args(op);
            ir.op_kind(op) == OpKind::ArrayGet
                && args[1] == i
                && (args[0] == a || self.cfg.fault == Some(SroaFault::SubstAnyArray))
        };
        let mut dep: BTreeMap<u32, bool> = BTreeMap::new();
        let mut list: Vec<ValueId> = Vec::new();
        let mut stack: Vec<(ValueId, bool)> = vec![(v, false)];
        while let Some((x, done)) = stack.pop() {
            if done {
                let any = ir
                    .op_args(ir.value_op(x))
                    .iter()
                    .any(|y| dep.get(&y.raw()) == Some(&true));
                dep.insert(x.raw(), any);
                if any {
                    list.push(x);
                }
                continue;
            }
            if dep.contains_key(&x.raw()) {
                continue;
            }
            if is_read(x) {
                dep.insert(x.raw(), true);
                list.push(x);
                continue;
            }
            let op = ir.value_op(x);
            if !clonable(ir.op_kind(op)) || ir.op_results(op).len() != 1 {
                dep.insert(x.raw(), false);
                continue;
            }
            stack.push((x, true));
            for y in ir.op_args(op) {
                if !dep.contains_key(&y.raw()) {
                    stack.push((y, false));
                }
            }
        }
        list
    }

    /// The ops that are gone once the pass has run: the inject, and each op of the cone that
    /// only the inject and ops that go read. A clone of an op that something else reads is a
    /// second reader of what the op reads, so a free value there stays one choice only when it is
    /// read through one `freeze`.
    fn row_ctx(&self, cone: &[ValueId], inject: OpId, many: bool) -> RowCtx {
        let ir = self.ir;
        let mut dead = BTreeSet::from([inject]);
        let mut inner: BTreeMap<u32, u32> = BTreeMap::new();
        for y in ir.op_args(inject) {
            *inner.entry(y.raw()).or_insert(0) += 1;
        }
        // The cone is children first: its readers come before it in the reverse.
        for x in cone.iter().rev() {
            let op = ir.value_op(*x);
            if ir.op_kind(op) == OpKind::ArrayGet {
                continue;
            }
            if self.seed.uses.of_value(*x) == inner.get(&x.raw()).copied().unwrap_or(0) {
                dead.insert(op);
                for y in ir.op_args(op) {
                    *inner.entry(y.raw()).or_insert(0) += 1;
                }
            }
        }
        RowCtx { many, dead, inner }
    }

    /// The value `v` in row `k` of the inject `at.0`: the cone cloned with the read replaced by
    /// element `k` of `base`, and each `undef` it reads as `operand` says.
    fn row_value(
        &mut self,
        cone: &[ValueId],
        v: ValueId,
        base: &[Ref],
        k: u32,
        at: (OpId, &RowCtx),
    ) -> Ref {
        let (inject, ctx) = at;
        if cone.is_empty() || !cone.contains(&v) {
            return self.operand(ctx, inject, v);
        }
        let ir = self.ir;
        let mut made: BTreeMap<u32, Ref> = BTreeMap::new();
        for x in cone {
            let op = ir.value_op(*x);
            if ir.op_kind(op) == OpKind::ArrayGet {
                made.insert(x.raw(), base[usize::try_from(k).unwrap_or(usize::MAX)]);
                self.counts.substituted += 1;
                continue;
            }
            let args: Vec<Ref> = ir
                .op_args(op)
                .iter()
                .map(|y| match made.get(&y.raw()) {
                    Some(r) => *r,
                    None => self.operand(ctx, op, *y),
                })
                .collect();
            self.extra.push(op);
            let tag = self.tag(op);
            let w = ir.value_width(*x);
            let r = match ir.op_kind(op) {
                OpKind::Extract => {
                    self.push(Make::Extract(args[0], ir.op_attr(op)[0], w), tag, None)
                }
                kind => self.push(Make::Nary(kind, args), tag, None),
            };
            made.insert(x.raw(), r);
        }
        made[&v.raw()]
    }

    /// The reads of the web: `array_get` and `bitcast` of an array to an integer.
    fn reads(&mut self) -> Result<(), Diagnostic> {
        let ops: Vec<OpId> = self.seed.ops.clone();
        for op in ops {
            let ir = self.ir;
            let args = ir.op_args(op);
            let res = ValueId::new(ir.op_results(op).start);
            match ir.op_kind(op) {
                OpKind::ArrayGet => {
                    let (n, _) = shape(ir, args[0]);
                    let tag = self.tag(op);
                    if let Some(c) = const_index(ir, args[1])
                        && c < u64::from(n)
                    {
                        let elems = self.row(op, args[0])?.clone();
                        if let Some(e) = usize::try_from(c).ok().and_then(|c| elems.get(c)) {
                            self.replace.push((res, *e));
                            continue;
                        }
                    }
                    let arr = self.created(op, args[0], tag)?;
                    let anchor = if self.cfg.fault == Some(SroaFault::DropAnchor) {
                        None
                    } else {
                        ir.op_anchor(op)
                    };
                    let r = self.push(Make::ArrayGet(arr, Ref::Old(args[1])), tag, anchor);
                    self.replace.push((res, r));
                    self.counts.reads += 1;
                }
                OpKind::Bitcast
                    if ir.value_ty(args[0]).is_array() && !ir.value_ty(res).is_array() =>
                {
                    let tag = self.tag(op);
                    let r = self.whole(op, args[0], tag)?;
                    self.replace.push((res, r));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The data and the reset value of each element register.
    fn finish_regs(&mut self) -> Result<(), Diagnostic> {
        for idx in 0..self.regs.len() {
            let (op, n) = (self.regs[idx].old, self.regs[idx].n as usize);
            let args = self.ir.op_args(op);
            let mut d = self.row(op, args[1])?.clone();
            let mut rv = match self.regs[idx].reset {
                Some(_) => {
                    let at = 2 + usize::from(self.regs[idx].en.is_some()) + 1;
                    Some(self.row(op, args[at])?.clone())
                }
                None => None,
            };
            if self.cfg.fault == Some(SroaFault::SwapRows) && n > 1 {
                d.reverse();
                if let Some(r) = rv.as_mut() {
                    r.reverse();
                }
            }
            self.regs[idx].d = d;
            self.regs[idx].rv = rv;
        }
        Ok(())
    }
}

/// Plans one web.
///
/// # Errors
/// `SYN1710` for a name that names no element, `SYN1711` for a web the pass cannot read.
pub fn plan_web(ir: &WordIr, seed: &WebSeed, cfg: SroaCfg) -> Result<WebPlan, Diagnostic> {
    let mut p = Planner {
        ir,
        seed,
        cfg,
        steps: Vec::new(),
        elems: BTreeMap::new(),
        konsts: BTreeMap::new(),
        eqs: BTreeMap::new(),
        created: BTreeMap::new(),
        whole: BTreeMap::new(),
        regs: Vec::new(),
        reg_of: BTreeMap::new(),
        replace: Vec::new(),
        extra: Vec::new(),
        copies: Vec::new(),
        frozen: BTreeMap::new(),
        rewire: Vec::new(),
        rewired: BTreeSet::new(),
        counts: SroaCounts::default(),
    };
    p.make_regs()?;
    for op in p.order()? {
        p.produce(op)?;
    }
    p.reads()?;
    p.finish_regs()?;
    p.counts.webs = 1;
    Ok(WebPlan {
        module: seed.module,
        steps: p.steps,
        regs: p.regs,
        replace: p.replace,
        kill: seed
            .ops
            .iter()
            .copied()
            .chain(p.extra.iter().copied())
            .collect(),
        copies: p.copies,
        rewire: p.rewire,
        counts: p.counts,
    })
}

/// What the row check needs of one web.
#[derive(Clone, Debug)]
pub struct WebEvidence {
    /// The module.
    pub module: WModuleId,
    /// The module name.
    pub name: String,
    /// The array registers and the element registers made for each.
    pub regs: Vec<RegEvidence>,
    /// The replaced values: the value before and its replacement.
    pub pairs: Vec<(ValueId, ValueId)>,
    /// Each `undef` that a row reads and its copy for that row: the check gives the copy the free
    /// value of the `undef`.
    pub copies: Vec<(ValueId, ValueId)>,
}

/// One array register and its element registers.
#[derive(Clone, Debug)]
pub struct RegEvidence {
    /// The array register.
    pub old: OpId,
    /// The elements.
    pub n: u32,
    /// The width of an element.
    pub w: u32,
    /// The name of the array register.
    pub name: String,
    /// The element registers, in element order.
    pub rows: Vec<OpId>,
    /// The name each element register has to carry.
    pub names: Vec<String>,
}

/// Where the ops and values of a module went in `reorder_module`, which returns it (the rule of
/// the new ids exists there only). The ids in the evidence of the pass are the ids after the call.
pub use sc_word::order::ReorderMap as Remap;

/// What the pass hands to its check.
#[derive(Clone, Debug, Default)]
pub struct SroaEvidence {
    /// The webs, in module and web order.
    pub webs: Vec<WebEvidence>,
    /// Where the values of each module went, by module.
    pub remaps: BTreeMap<u32, Remap>,
}

/// The pass `sroa`.
#[derive(Debug)]
pub struct Sroa {
    /// What the pass does.
    pub cfg: SroaCfg,
    /// What the last run did.
    pub counts: SroaCounts,
}

impl Sroa {
    /// The pass with `cfg`.
    #[must_use]
    pub fn with(cfg: SroaCfg) -> Sroa {
        Sroa {
            cfg,
            counts: SroaCounts::default(),
        }
    }

    /// The pass with the settings of the knobs: the self-check knob.
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    pub fn from_knobs(knobs: &sc_api::knob::KnobValues) -> Result<Sroa, Diagnostic> {
        Ok(Sroa::with(SroaCfg {
            fault: None,
            evidence: crate::knobs::self_check_on(knobs)?,
        }))
    }

    /// The description of the pass. It declares the type `!array` as its input, not op kinds:
    /// an array register that only a `bitcast` or a `mux` reads holds no `array_*` op.
    pub const META: PassMeta = PassMeta::new(
        "sroa",
        "Split each register of array type into one register per element",
        IrKind::Word,
    )
    .with_parts(&[sc_api::fact::Fact::Word], &[sc_api::fact::Fact::Word])
    .with_knobs(&["synth", "run.self_check", "sat"])
    .with_codes(&[
        "SYN1701", "SYN1702", "SYN1703", "SYN1705", "SYN1710", "SYN1711", "SYN1712", "SYN1713",
        "WRD0140",
    ])
    .with_phases(&[
        "sroa",
        "scan",
        "plan",
        "apply",
        "structure",
        "specs",
        "build_web",
        "sweep",
        "units",
    ])
    .with_facts(&[sc_api::fact::Fact::Word], &[], &[])
    .with_input_kinds(&["!array"])
    .with_check(CheckKind::Output {
        by: OutputBy::Prove {
            conflicts: "sat.inproc_conflicts",
        },
    });
}

/// The value that `r` stands for once the ops of the plan exist.
fn value_of(r: Ref, made: &[ValueId], q: &[Vec<ValueId>]) -> ValueId {
    match r {
        Ref::Old(v) => v,
        Ref::New(i) => made[i as usize],
        Ref::Q(r, k) => q[r as usize][k as usize],
    }
}

/// What applying one plan made.
struct Applied {
    /// The new ops that nothing may read in the end.
    cands: Vec<OpId>,
    /// The replaced values.
    replace: Vec<(ValueId, ValueId)>,
    /// The evidence of the web.
    evidence: WebEvidence,
}

/// The outputs and the ops of the element registers of each register of a plan.
type NewRegs = (Vec<Vec<ValueId>>, Vec<Vec<OpId>>);

/// What the plans of one module share while they are applied, in web order.
#[derive(Default)]
struct ModuleState {
    /// The `freeze` of each `undef` (raw value) that a web asked for.
    frozen: BTreeMap<u32, ValueId>,
    /// The copies made of each `undef` (raw value) so far: the next number of a `pad` leaf.
    pads: BTreeMap<u32, u32>,
}

/// The element registers of `plan`, with a placeholder datum (a zero of their width: the data reads
/// the outputs of the registers, so it is set once the ops are made). A clock, enable or reset
/// signal that is a value of the plan gets a placeholder too. Gives the outputs and the ops
/// of each register, and adds the placeholders to `cands`.
fn make_regs(
    ir: &mut WordIr,
    plan: &WebPlan,
    cands: &mut Vec<OpId>,
) -> Result<NewRegs, Diagnostic> {
    let m = plan.module;
    let mut zeros: BTreeMap<u32, ValueId> = BTreeMap::new();
    let mut zero = |ir: &mut WordIr, w: u32| -> Result<ValueId, Diagnostic> {
        if let Some(z) = zeros.get(&w) {
            return Ok(*z);
        }
        let bits = Bits::zero(w);
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None)?;
        cands.push(op);
        let z = ValueId::new(ir.op_results(op).start);
        zeros.insert(w, z);
        Ok(z)
    };
    let mut q: Vec<Vec<ValueId>> = Vec::new();
    let mut new_regs: Vec<Vec<OpId>> = Vec::new();
    for r in &plan.regs {
        let data = zero(ir, r.w)?;
        let one = zero(ir, 1)?;
        let held = |x: Ref| if let Ref::Old(v) = x { v } else { one };
        let mut qs = Vec::with_capacity(r.n as usize);
        let mut ops = Vec::with_capacity(r.n as usize);
        for name in &r.names {
            let reset = r.reset.map(|(kind, signal)| Reset {
                kind,
                signal: held(signal),
                value: data,
            });
            let op = ir.add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk: held(r.clk),
                    d: data,
                    en: r.en.map(held),
                    reset,
                },
                r.tag,
                None,
            )?;
            if r.keep {
                ir.set_op_keep(op, true)?;
            }
            qs.push(ValueId::new(ir.op_results(op).start));
            ops.push(op);
        }
        q.push(qs);
        new_regs.push(ops);
    }
    Ok((q, new_regs))
}

/// Adds the op of step `s`; `get` gives the value of a reference.
fn add_step(
    ir: &mut WordIr,
    m: WModuleId,
    s: &Step,
    get: &dyn Fn(Ref) -> ValueId,
) -> Result<OpId, Diagnostic> {
    Ok(match &s.make {
        Make::Const(b) => ir.add_op(m, OpSpec::Const(b), None, None)?,
        Make::Icmp(pred, a, b) => ir.add_op(
            m,
            OpSpec::Icmp {
                pred: *pred,
                a: get(*a),
                b: get(*b),
            },
            s.tag,
            None,
        )?,
        Make::Extract(a, low, width) => ir.add_op(
            m,
            OpSpec::Extract {
                a: get(*a),
                low: *low,
                width: *width,
            },
            s.tag,
            None,
        )?,
        Make::Nary(kind, args) => {
            let vs: Vec<ValueId> = args.iter().map(|a| get(*a)).collect();
            ir.add_op(
                m,
                OpSpec::Nary {
                    kind: *kind,
                    args: &vs,
                },
                s.tag,
                None,
            )?
        }
        Make::Mux(sel, t, f) => ir.add_op(
            m,
            OpSpec::Mux {
                sel: get(*sel),
                t: get(*t),
                f: get(*f),
            },
            s.tag,
            None,
        )?,
        Make::Freeze(a) => ir.add_op(m, OpSpec::Freeze { a: get(*a) }, s.tag, None)?,
        Make::Undef(width, _) => ir.add_op(m, OpSpec::Undef { width: *width }, s.tag, None)?,
        Make::FreezeUndef(u) => ir.add_op(m, OpSpec::Freeze { a: *u }, s.tag, None)?,
        Make::ArrayCreate(args) => {
            let vs: Vec<ValueId> = args.iter().map(|a| get(*a)).collect();
            ir.add_op(m, OpSpec::ArrayCreate { args: &vs }, s.tag, None)?
        }
        Make::ArrayGet(a, i) => ir.add_op(
            m,
            OpSpec::ArrayGet {
                a: get(*a),
                i: get(*i),
            },
            s.tag,
            None,
        )?,
    })
}

/// Sets the clock, enable and reset signal of the element register `op` that are values of the
/// plan (the register was made with a placeholder for them).
fn set_signals(
    ir: &mut WordIr,
    op: OpId,
    r: &RegPlan,
    get: &dyn Fn(Ref) -> ValueId,
) -> Result<(), Diagnostic> {
    if !matches!(r.clk, Ref::Old(_)) {
        ir.set_arg(op, 0, get(r.clk))?;
    }
    if let Some(en) = r.en
        && !matches!(en, Ref::Old(_))
    {
        ir.set_arg(op, 2, get(en))?;
    }
    if let Some((_, signal)) = r.reset
        && !matches!(signal, Ref::Old(_))
    {
        ir.set_arg(op, 2 + u32::from(r.en.is_some()), get(signal))?;
    }
    Ok(())
}

/// Adds the ops of `plan` to `ir`.
fn apply_web(
    ir: &mut WordIr,
    plan: &WebPlan,
    name: &str,
    evidence: bool,
    st: &mut ModuleState,
) -> Result<Applied, Diagnostic> {
    let m = plan.module;
    let mut cands: Vec<OpId> = Vec::new();
    let (q, new_regs) = make_regs(ir, plan, &mut cands)?;
    let mut made: Vec<ValueId> = Vec::with_capacity(plan.steps.len());
    for s in &plan.steps {
        if let Make::FreezeUndef(u) = &s.make
            && let Some(v) = st.frozen.get(&u.raw())
        {
            made.push(*v);
            continue;
        }
        let get = |r: Ref| value_of(r, &made, &q);
        let op = add_step(ir, m, s, &get)?;
        let anchor = match &s.make {
            Make::Undef(_, source) => {
                let d = st.pads.entry(source.raw()).or_insert(0);
                let leaf = Leaf::Pad(*d);
                *d += 1;
                s.anchor.map(|a| a.with_leaf(leaf))
            }
            _ => s.anchor,
        };
        if anchor.is_some() {
            ir.set_op_anchor(op, anchor)?;
        }
        cands.push(op);
        let v = ValueId::new(ir.op_results(op).start);
        if let Make::FreezeUndef(u) = &s.make {
            st.frozen.insert(u.raw(), v);
        }
        made.push(v);
    }
    for (op, slot, r) in &plan.rewire {
        ir.set_arg(*op, *slot, value_of(*r, &made, &q))?;
    }
    for (ri, r) in plan.regs.iter().enumerate() {
        for k in 0..r.n as usize {
            let op = new_regs[ri][k];
            set_signals(ir, op, r, &|x| value_of(x, &made, &q))?;
            ir.set_arg(op, 1, value_of(r.d[k], &made, &q))?;
            if let Some(rv) = &r.rv {
                let at = 2 + u32::from(r.en.is_some()) + 1;
                ir.set_arg(op, at, value_of(rv[k], &made, &q))?;
            }
        }
    }
    let replace: Vec<(ValueId, ValueId)> = plan
        .replace
        .iter()
        .map(|(old, r)| (*old, value_of(*r, &made, &q)))
        .collect();
    let evidence = if evidence {
        WebEvidence {
            module: m,
            name: name.to_owned(),
            regs: plan
                .regs
                .iter()
                .zip(new_regs)
                .map(|(r, rows)| RegEvidence {
                    old: r.old,
                    n: r.n,
                    w: r.w,
                    name: r.name.clone(),
                    rows,
                    names: r.names.clone(),
                })
                .collect(),
            pairs: replace.clone(),
            copies: plan
                .copies
                .iter()
                .map(|(old, at)| (*old, made[*at as usize]))
                .collect(),
        }
    } else {
        WebEvidence {
            module: m,
            name: name.to_owned(),
            regs: Vec::new(),
            pairs: Vec::new(),
            copies: Vec::new(),
        }
    };
    Ok(Applied {
        cands,
        replace,
        evidence,
    })
}

impl Pass<WordSubject> for Sroa {
    type Evidence = SroaEvidence;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut WordSubject,
        env: &mut Env,
    ) -> Result<SroaEvidence, Diagnostic> {
        self.counts = SroaCounts::default();
        if let Some(d) = check_stage(&subject.ir, Stage::MemoryMap)
            .into_iter()
            .next()
        {
            return Err(d);
        }
        let ir = &subject.ir;
        let modules: Vec<WModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .collect();
        let scan = env.live.phase("scan");
        let found = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| Ok(scan_module(ir, *m)),
        )?;
        let seeds: Vec<WebSeed> = found.into_iter().flatten().collect();
        if seeds.is_empty() {
            return Ok(SroaEvidence::default());
        }
        drop(scan);
        let cfg = self.cfg;
        let plan = env.live.phase("plan");
        let plans = try_map_costed(&seeds, |s| s.cost, |_, s| plan_web(ir, s, cfg))?;
        drop(plan);
        let _apply = env.live.phase("apply");
        let mut out = subject.ir.clone();
        let mut evidence = SroaEvidence::default();
        let mut counts = SroaCounts::default();
        // The plans in module order: all webs of a module, then its one replacement.
        let mut at = 0;
        while at < seeds.len() {
            let m = seeds[at].module;
            let first_web = evidence.webs.len();
            let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
            let mut cands: Vec<OpId> = Vec::new();
            let mut state = ModuleState::default();
            while at < seeds.len() && seeds[at].module == m {
                let plan = &plans[at];
                let applied = apply_web(&mut out, plan, &seeds[at].name, cfg.evidence, &mut state)?;
                map.extend(applied.replace);
                cands.extend(applied.cands);
                cands.extend(plan.kill.iter().copied());
                // The old registers go with their web; their element registers stay.
                evidence.webs.push(applied.evidence);
                counts.webs += plan.counts.webs;
                counts.regs += plan.counts.regs;
                counts.rows += plan.counts.rows;
                counts.substituted += plan.counts.substituted;
                counts.reads += plan.counts.reads;
                at += 1;
            }
            out.replace_uses_map(&resolve_chains(&map))?;
            cands.sort_unstable();
            cands.dedup();
            out.kill_unread_among(m, cands)?;
            let order = out.topological_order(m);
            let remap = out.reorder_module(m, &order)?;
            // The evidence names the ops after the reorder, which gives them new ids; the ids of
            // the old registers and replaced values are those of the input.
            for web in &mut evidence.webs[first_web..] {
                for r in &mut web.regs {
                    for row in &mut r.rows {
                        *row = remap.after_op(*row);
                    }
                }
                for (_, new) in web.pairs.iter_mut().chain(web.copies.iter_mut()) {
                    *new = remap.after(*new);
                }
            }
            if cfg.evidence {
                evidence.remaps.insert(m.raw(), remap);
            }
        }
        if let Some(d) = check_stage(&out, Stage::Sroa).into_iter().next() {
            return Err(d);
        }
        subject.ir = out;
        self.counts = counts;
        Ok(evidence)
    }
}
