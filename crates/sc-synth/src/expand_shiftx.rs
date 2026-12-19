//! `expand_shiftx`: the extract at a computed start (`shiftx`) as one of two forms.
//!
//! The pass runs in the stage `lower` after `expand_array_get` and leaves no `shiftx`
//! (`Stage::ExpandShiftx`). Bit `j` of `shiftx(a, s)` is bit `s + j` of `a`; a bit at or above
//! the width of `a` is free (`undef`), and so is every bit when `s` is at least the width of `a`.
//! Each op becomes
//!
//! - the shift ([`mech`], the mechanical form): the operand padded above with `n` free bits
//!   (`Pad(0)`), shifted right by the low bits of the start, cut to `n` bits, and
//!   `mux(s >= wa, d, cut)` with a free value `d` (`High`, the leaf that `expand_array_get` gives
//!   the free value of an index past the end) when the start can reach `wa`;
//! - the tree, when the start has an affine form `c * x + d` over a value `x`
//!   (`sc_word::affine`) and the tree has fewer two-input selects than the
//!   shift ([`sc_word::select_form::tree_is_smaller`]): a balanced `mux` tree on the bits of `x`
//!   with one leaf for each value of `x`, the bits of `a` at that start.
//!
//! The shift is the mechanical form, so its output carries no record. The tree reads `0` where the
//! shift reads a free value: a bit above `a` in a leaf is `Pad(0) = 0`, a leaf that starts at or
//! above the width of `a` is `High = 0`; each is a record ([`UndefRecord`]) written only when a
//! leaf reads it. A constant start is the mechanical form folded, with no record; the free bits
//! stay where the form has them. Every op the pass makes carries the region tag of the op and the
//! anchor of its free values, `(anchor of the op, Pad(d))`.
//!
//! The operand has free bits of its own where `lower` marks them as don't-care (the one rule of
//! `lower::dc`, found by `free_runs`). The shift reads them as the fill of `lower`, which is 0. A
//! tree that read them would let a `mux` of `lower` take their other arm, which the shift of the
//! golden side cannot, so the tree reads 0 there (`cleaned`) and needs no record. A search over
//! `ShiftxCfg::free_budget` leaves the op as the shift and counts it in the metric
//! `synth.expand_shiftx.free_search_over_budget`.
//!
//! The terms are built with the constructor of the fold graph with `NoUndefArm`, in parallel by
//! chunks of ops costed by the terms they build ([`op_cost`]: about `2^xw * n` for a tree, a
//! constant for a shift; [`CHUNK`] units a chunk), and interned against the module in the serial
//! splice of `rewrite/word.rs`, so the output is a fixpoint of `canonicalize{undef=false}`. The
//! serial parts are the seeds (one scan of each module, in parallel across modules), the splice
//! (linear in the ops added) and the one clone of the Word IR (shared columns),
//! `replace_uses_map`, `kill_unread_among` and reorder of each module that holds a `shiftx`: these
//! are O(module) (a flat design is one module) and run only when the op exists. Peak memory is the
//! terms of `4 * threads` chunks. A tree has fewer leaf bits than the shift it replaces has selects, so the work of one
//! op is bounded by the cost of the shift.
//!
//! The self-check is [`ExpandRefinement`](crate::expand_array_get::ExpandRefinement) (R4, `SYN1704`): the mechanical form with its records
//! and the output are lowered by `lower` and compared, as for `expand_array_get`, with every free
//! value that no record refines an input shared by anchor. For a tree the mechanical side reads
//! the start through a copy of its own chain of ops over `x` (at most [`MAX_CHAIN`] ops), so a
//! wrong affine form is a difference too.

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_core::id::DpRegionId;
use sc_kernel::Env;
use sc_pass::rewrite::{RoundCfg, run_round};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::affine::affine;
use sc_word::select_form::tree_is_smaller;
use sc_word::{
    Anchor, Bits, Built, Leaf, Node, OpId, OpKind, Pred, Stage, TermBuilder, UndefRecord,
    UndefValue, ValueId, WModuleId, WordIr, check_stage,
};

use crate::codes::SYN1707;
use crate::expand_array_get::{Done, ExpandCounts, ExpandEvidence, Refinements, Spec, fold_opts};
use crate::rewrite::{ExpandRule, ExpandTarget, RuleGen};
use crate::word::WordSubject;

/// The cost of one chunk of ops, in terms built ([`op_cost`]).
pub const CHUNK: u64 = 1 << 10;

/// The work that the search for the free bits of an operand may do (`ShiftxCfg::free_budget`): one unit
/// for each op it visits and for each bit of a mask it builds or reads.
pub const FREE_BUDGET: u64 = 1 << 22;

/// The cost of the terms of a shift, and the least cost of any op.
pub const SHIFT_COST: u64 = 32;

/// The most ops of the chain below a start that a tree copies for its check.
pub const MAX_CHAIN: usize = 256;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftxFault {
    /// The records are not written.
    DropRecord,
    /// The ops made for an op do not carry its region tag.
    DropTag,
    /// The other form is chosen.
    FlipForm,
    /// The leaves of a tree read the affine offset one too high.
    WrongOffset,
    /// The tree reads the free bits of its operand (the cleaning of the tree side is skipped;
    /// the mechanical side of the check still reads them as 0).
    SkipClean,
}

impl ShiftxFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [ShiftxFault] = &[
        ShiftxFault::DropRecord,
        ShiftxFault::DropTag,
        ShiftxFault::FlipForm,
        ShiftxFault::WrongOffset,
        ShiftxFault::SkipClean,
    ];

    /// The name after `expand_shiftx.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ShiftxFault::DropRecord => "drop_record",
            ShiftxFault::DropTag => "drop_tag",
            ShiftxFault::FlipForm => "flip_form",
            ShiftxFault::WrongOffset => "wrong_offset",
            ShiftxFault::SkipClean => "skip_clean",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<ShiftxFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the pass does, as the knobs give it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShiftxCfg {
    /// Take the tree where it has fewer selects than the shift
    /// (`synth.word.expand_shiftx.tree`); off, every extract is the shift.
    pub tree: bool,
    /// A fault for the tests.
    pub fault: Option<ShiftxFault>,
    /// Keep what the check needs: the mechanical form of each op.
    pub evidence: bool,
    /// The cost of one chunk of ops ([`CHUNK`]; a test makes it smaller to get many chunks).
    pub chunk: u64,
    /// The work that the search for the free bits of an operand may do ([`FREE_BUDGET`]; a test
    /// makes it smaller). Over it, the op is the shift.
    pub free_budget: u64,
    /// The golden side of `synth.check`: every op is its mechanical form (the shift, a constant
    /// start folded), no tree, no record.
    pub golden: bool,
}

impl ShiftxCfg {
    /// The budget of the search for the free bits of an operand, `None` when no op takes the tree
    /// (the golden side and the knob off) and the search is not made.
    #[must_use]
    pub fn free_search(&self) -> Option<u64> {
        (!self.golden && (self.tree || self.fault == Some(ShiftxFault::FlipForm)))
            .then_some(self.free_budget)
    }

    /// The configuration of the golden side.
    #[must_use]
    pub fn for_golden() -> ShiftxCfg {
        ShiftxCfg {
            tree: false,
            fault: None,
            evidence: true,
            chunk: CHUNK,
            free_budget: FREE_BUDGET,
            golden: true,
        }
    }
}

/// An operand of an op of the chain below a start.
#[derive(Clone, Copy, Debug)]
pub enum ChainArg {
    /// The value `x` the chain starts from.
    X,
    /// The op at this place of the chain.
    Op(usize),
}

/// One op of the chain below a start, in an order in which every op comes after its operands.
#[derive(Clone, Debug)]
pub struct ChainOp {
    /// The kind.
    pub kind: OpKind,
    /// The result width.
    pub width: u32,
    /// The lowest bit of an `extract`.
    pub low: u32,
    /// The bits of a `const`.
    pub bits: Option<Bits>,
    /// The operands.
    pub args: Vec<ChainArg>,
}

/// The affine form of the start of an op that a tree reads, and the chain of ops that makes the
/// start from `x`.
#[derive(Clone, Debug)]
pub struct TreePlan {
    /// The value `x` below the start.
    pub x: ValueId,
    /// Its width.
    pub xw: u32,
    /// The factor.
    pub c: i128,
    /// The offset.
    pub d: i128,
    /// The ops from `x` to the start (empty when the start is `x`).
    pub chain: Vec<ChainOp>,
}

/// The chain of ops from `x` to `start`: constants, extensions, `extract`, `concat` and the
/// arithmetic that the affine form follows. `None` when another op or leaf is below the start or
/// the chain is longer than [`MAX_CHAIN`].
fn chain_of(ir: &WordIr, start: ValueId, x: ValueId) -> Option<Vec<ChainOp>> {
    let mut chain: Vec<ChainOp> = Vec::new();
    let mut at: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    if start == x {
        return Some(chain);
    }
    let mut stack: Vec<(ValueId, bool)> = vec![(start, false)];
    while let Some((v, done)) = stack.pop() {
        if v == x || at.contains_key(&v.raw()) {
            continue;
        }
        let op = ir.value_op(v);
        let kind = ir.op_kind(op);
        if !matches!(
            kind,
            OpKind::Const
                | OpKind::Extract
                | OpKind::Zext
                | OpKind::Sext
                | OpKind::Concat
                | OpKind::Add
                | OpKind::Sub
                | OpKind::Mul
                | OpKind::Neg
                | OpKind::Shl
        ) {
            return None;
        }
        let args = ir.op_args(op);
        if !done {
            stack.push((v, true));
            stack.extend(args.iter().map(|a| (*a, false)));
            if stack.len() > 4 * MAX_CHAIN {
                return None;
            }
            continue;
        }
        if chain.len() >= MAX_CHAIN {
            return None;
        }
        let mut refs = Vec::with_capacity(args.len());
        for a in &args {
            refs.push(if *a == x {
                ChainArg::X
            } else {
                ChainArg::Op(*at.get(&a.raw())?)
            });
        }
        at.insert(v.raw(), chain.len());
        chain.push(ChainOp {
            kind,
            width: ir.value_width(v),
            low: ir.op_attr(op)[0],
            bits: (kind == OpKind::Const).then(|| ir.const_bits(op)),
            args: refs,
        });
    }
    Some(chain)
}

/// One `shiftx`, read for its expansion.
#[derive(Clone, Debug)]
pub struct ShiftxItem {
    /// The module.
    pub module: WModuleId,
    /// The op.
    pub op: OpId,
    /// Its result.
    pub result: ValueId,
    /// The operand.
    pub a: ValueId,
    /// Its width.
    pub wa: u32,
    /// The start.
    pub start: ValueId,
    /// Its width.
    pub ws: u32,
    /// The result width.
    pub n: u32,
    /// The region tag of the op.
    pub tag: Option<DpRegionId>,
    /// The anchor of the op.
    pub anchor: Anchor,
    /// The start when a `const` makes it (saturated at `u64::MAX`).
    pub const_start: Option<u64>,
    /// The affine form of the start, when a tree can read it.
    pub plan: Option<TreePlan>,
    /// The runs `(low bit, width)` of the operand that `lower` reads as don't-care (`free_runs`).
    /// A tree reads 0 there, as the shift does when `lower` fills the free value.
    pub free: Vec<(u32, u32)>,
    /// The search for `free` was over its budget, so the form is the shift.
    pub free_over_budget: bool,
}

/// The operand with its free runs replaced by 0: what the tree reads. The shift of the golden side
/// reads the free bits as the fill of `lower`, which is 0.
fn cleaned(b: &mut TermBuilder, a: Node, free: &[(u32, u32)], wa: u32) -> Node {
    if free.is_empty() {
        return a;
    }
    let mut parts: Vec<Node> = Vec::new();
    let mut top = wa;
    for &(lo, len) in free.iter().rev() {
        let end = lo + len;
        if top > end {
            parts.push(b.extract(a, end, top - end));
        }
        parts.push(b.konst(Bits::zero(len)));
        top = lo;
    }
    if top > 0 {
        parts.push(b.extract(a, 0, top));
    }
    b.nary(OpKind::Concat, wa, &parts)
}

/// The bits of the amount of the shift: the start is at most `wa - 1` where it is in range.
fn amount_bits(wa: u32) -> u32 {
    (32 - wa.saturating_sub(1).leading_zeros()).max(1)
}

/// The affine plan of the start of an op, without its chain: the value below the start, its
/// width, the factor and the offset; `None` when no tree can read it.
fn plan_head(ir: &WordIr, start: ValueId) -> Option<(ValueId, u32, i128, i128)> {
    let f = affine(ir, start, false);
    let xw = ir.value_width(f.x);
    (f.c != 0).then_some((f.x, xw, f.c, f.d))
}

/// The cost of the terms that the pass builds for a `shiftx`: `2^xw * n` for a tree and
/// [`SHIFT_COST`] for a shift or a constant start. It is the unit of the chunks, so a design of a
/// few hundred shifts still splits across threads and one wide tree is a chunk of its own.
#[must_use]
pub fn op_cost(cfg: &ShiftxCfg, ir: &WordIr, op: OpId) -> u64 {
    let args = ir.op_args(op);
    let (wa, n) = (
        ir.value_width(args[0]),
        ir.value_width(ValueId::new(ir.op_results(op).start)),
    );
    if const_u64(ir, args[1]).is_some() {
        return SHIFT_COST;
    }
    match plan_head(ir, args[1]) {
        Some((_, xw, _, _)) if cfg.tree && tree_is_smaller(xw, n, wa + n) => {
            SHIFT_COST + (1u64 << xw) * u64::from(n)
        }
        _ => SHIFT_COST,
    }
}

/// The shape of an op: the widths and the anchor of its free values.
#[derive(Clone, Copy, Debug)]
pub struct MechShape {
    /// The width of the operand.
    pub wa: u32,
    /// The width of the start.
    pub ws: u32,
    /// The result width.
    pub n: u32,
    /// The anchor of the op.
    pub anchor: Anchor,
}

/// The mechanical form: the shift. `a` and `start` are nodes of `b`. The padding of the operand is
/// `(anchor, Pad(0))` and the free value of a start past the operand `(anchor, High)`, in this
/// order; the second exists only when `ws` bits can reach `wa`. `High` has the role it has in
/// `expand_array_get`: the free value of an index that is past the end.
///
/// For a constant start the `TermBuilder` fold reduces the form to bit moves, or to the free value
/// `High` for a start past the operand; the golden side builds it the same way.
pub fn mech(b: &mut TermBuilder, a: Node, start: Node, shape: &MechShape) -> Node {
    let MechShape { wa, ws, n, anchor } = *shape;
    let pw = wa + n;
    let aw = amount_bits(wa);
    let pad = b.undef(n, Some(anchor.with_leaf(Leaf::Pad(0))));
    let padded = b.nary(OpKind::Concat, pw, &[pad, a]);
    let low = if ws > aw {
        b.extract(start, 0, aw)
    } else {
        start
    };
    let amt = b.ext(OpKind::Zext, low, pw);
    let shifted = b.nary(OpKind::ShrU, pw, &[padded, amt]);
    let picked = b.extract(shifted, 0, n);
    // The start can reach the width of the operand only when `2^ws > wa`.
    if ws >= 32 || (1u64 << ws) > u64::from(wa) {
        let d = b.undef(n, Some(anchor.with_leaf(Leaf::High)));
        let limit = b.konst(Bits::from_u64(ws, u64::from(wa)).unwrap_or_else(|_| Bits::zero(ws)));
        let past = b.icmp(Pred::Uge, start, limit);
        b.mux(past, d, picked)
    } else {
        picked
    }
}

/// The value of a `const` as a `u64`, saturated.
fn const_u64(ir: &WordIr, v: ValueId) -> Option<u64> {
    let op = ir.value_op(v);
    if ir.op_kind(op) != OpKind::Const {
        return None;
    }
    let bits = ir.const_bits(op);
    let w = bits.words();
    if w.iter().skip(2).any(|x| *x != 0) {
        return Some(u64::MAX);
    }
    Some(
        u64::from(w.first().copied().unwrap_or(0))
            | u64::from(w.get(1).copied().unwrap_or(0)) << 32,
    )
}

/// One `shiftx`, read from `ir`.
///
/// # Errors
/// `SYN1707` for an op without an anchor.
pub fn read_item(
    ir: &WordIr,
    module: WModuleId,
    op: OpId,
    free_budget: Option<u64>,
) -> Result<ShiftxItem, Diagnostic> {
    let args = ir.op_args(op);
    let (a, start) = (args[0], args[1]);
    let result = ValueId::new(ir.op_results(op).start);
    let Some(anchor) = ir.op_anchor(op) else {
        return Err(Diagnostic::new(
            SYN1707,
            format!(
                "module {}: {op} (shiftx) has no anchor, so its padding cannot be named",
                ir.module_name(module)
            ),
        ));
    };
    let const_start = const_u64(ir, start);
    // A tree needs the free bits of the operand: when they cannot be found, the shift is the form.
    let free = match free_budget {
        Some(budget) if const_start.is_none() => crate::lower::dc::free_runs(ir, a, budget),
        _ => Some(Vec::new()),
    };
    let plan = if const_start.is_some() || free.is_none() || free_budget.is_none() {
        None
    } else {
        plan_head(ir, start).and_then(|(x, xw, c, d)| {
            chain_of(ir, start, x).map(|chain| TreePlan { x, xw, c, d, chain })
        })
    };
    Ok(ShiftxItem {
        module,
        op,
        result,
        a,
        wa: ir.value_width(a),
        start,
        ws: ir.value_width(start),
        n: ir.value_width(result),
        tag: ir.op_dp_region(op),
        anchor,
        const_start,
        plan,
        free_over_budget: free.is_none(),
        free: free.unwrap_or_default(),
    })
}

/// What the tree read: whether a leaf has bits above the operand and whether a leaf starts past it.
#[derive(Clone, Copy, Debug, Default)]
struct TreeUse {
    partial: bool,
    past: bool,
}

/// The tree of `item` over the bits of `x`.
#[allow(
    clippy::many_single_char_names,
    reason = "a is the operand, x the value below the start, s a start, b the builder"
)]
fn tree(
    b: &mut TermBuilder,
    item: &ShiftxItem,
    plan: &TreePlan,
    offset: i128,
    clean: bool,
) -> (Node, TreeUse) {
    let (wa, n) = (item.wa, item.n);
    let a = b.leaf(item.a, wa);
    let a = if clean {
        cleaned(b, a, &item.free, wa)
    } else {
        a
    };
    let x = b.leaf(plan.x, plan.xw);
    let mut used = TreeUse::default();
    let zeros = |b: &mut TermBuilder, w: u32| b.konst(Bits::zero(w));
    let mut level = Vec::with_capacity(1usize << plan.xw);
    for u in 0..(1u64 << plan.xw) {
        let sv = plan
            .c
            .checked_mul(i128::from(u))
            .and_then(|m| m.checked_add(plan.d + offset));
        let leaf = match sv {
            Some(sv) if (0..i128::from(wa)).contains(&sv) => {
                let s = u32::try_from(sv).unwrap_or(0);
                let k = n.min(wa - s);
                let got = b.extract(a, s, k);
                if k < n {
                    used.partial = true;
                    let hi = zeros(b, n - k);
                    b.nary(OpKind::Concat, n, &[hi, got])
                } else {
                    got
                }
            }
            _ => {
                used.past = true;
                zeros(b, n)
            }
        };
        level.push(leaf);
    }
    let mut j = 0;
    while level.len() > 1 {
        let sel = b.extract(x, j, 1);
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            next.push(match pair {
                [lo, hi] if lo == hi => *lo,
                [lo, hi] => b.mux(sel, *hi, *lo),
                [only] => *only,
                _ => unreachable!("chunks of two"),
            });
        }
        level = next;
        j += 1;
    }
    (level[0], used)
}

/// The start as the chain of ops of the Word IR over `x`, built into `m`: the check compares the
/// mechanical form over `x`, the value the tree reads, with the start the way the module makes it.
fn start_of_x(m: &mut TermBuilder, plan: &TreePlan) -> Node {
    let x = m.leaf(plan.x, plan.xw);
    let mut nodes: Vec<Node> = Vec::with_capacity(plan.chain.len());
    for op in &plan.chain {
        let args: Vec<Node> = op
            .args
            .iter()
            .map(|a| match a {
                ChainArg::X => x,
                ChainArg::Op(k) => nodes[*k],
            })
            .collect();
        nodes.push(match (op.kind, &op.bits) {
            (OpKind::Const, Some(bits)) => m.konst(bits.clone()),
            (OpKind::Extract, _) => m.extract(args[0], op.low, op.width),
            (OpKind::Zext | OpKind::Sext, _) => m.ext(op.kind, args[0], op.width),
            _ => m.nary(op.kind, op.width, &args),
        });
    }
    nodes.last().copied().unwrap_or(x)
}

/// The mechanical form of `item` for the check (a constant start is the constant; the start of a
/// tree is its form over `x`, see [`start_of_x`]).
fn mechanical(
    item: &ShiftxItem,
    shape: &MechShape,
    tree: Option<&TreePlan>,
) -> Result<Built, Diagnostic> {
    let mut m = TermBuilder::new(fold_opts());
    let a = m.leaf(item.a, item.wa);
    // The tree reads 0 where `lower` reads a free bit of the operand; the form it is compared with
    // reads the same.
    let a = if tree.is_some() {
        cleaned(&mut m, a, &item.free, item.wa)
    } else {
        a
    };
    let start = match (item.const_start, tree) {
        (Some(c), _) => m.konst(Bits::from_u64(item.ws, c.min(max_of(item.ws)))?),
        (None, Some(plan)) => start_of_x(&mut m, plan),
        (None, None) => m.leaf(item.start, item.ws),
    };
    let root = mech(&mut m, a, start, shape);
    Ok(m.finish(&[root]))
}

/// The largest value of `w` bits, saturated at `u64::MAX`.
fn max_of(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }
}

/// Whether the tree is the form of `item` under `cfg`.
fn tree_form<'a>(cfg: &ShiftxCfg, item: &'a ShiftxItem) -> Option<&'a TreePlan> {
    let plan = item.plan.as_ref()?;
    let rule = cfg.tree && tree_is_smaller(plan.xw, item.n, item.wa + item.n);
    let take = if cfg.fault == Some(ShiftxFault::FlipForm) {
        !rule
    } else {
        rule
    };
    take.then_some(plan)
}

/// Expands one `shiftx`.
///
/// # Errors
/// Only an internal fault of the builders (a constant that does not fit).
pub fn expand_item(cfg: &ShiftxCfg, item: &ShiftxItem) -> Result<Done, Diagnostic> {
    let tag = if cfg.fault == Some(ShiftxFault::DropTag) {
        None
    } else {
        item.tag
    };
    let shape = MechShape {
        wa: item.wa,
        ws: item.ws,
        n: item.n,
        anchor: item.anchor,
    };
    if cfg.golden {
        // The golden side: the mechanical form only; the refinements of the netlist side come
        // from its records.
        let built = mechanical(item, &shape, None)?;
        let spec = cfg.evidence.then_some(Spec::Shiftx {
            a: (item.a, item.wa),
            start: (item.start, item.ws),
            n: item.n,
            const_start: item.const_start,
        });
        let check = cfg.evidence.then(|| (built.clone(), built.clone()));
        return Ok(Done {
            module: item.module,
            op: item.op,
            result: item.result,
            built,
            tag,
            records: Vec::new(),
            anchor: item.anchor,
            idx: (item.start, item.ws),
            decoded: false,
            tree: false,
            free_over_budget: false,
            check,
            what: "extracts",
            spec,
        });
    }
    let mut b = TermBuilder::new(fold_opts());
    let mut records: Refinements = Vec::new();
    let mut is_tree = false;
    let mut used_plan: Option<&TreePlan> = None;
    let root = if let Some(c) = item.const_start {
        let a = b.leaf(item.a, item.wa);
        let start = b.konst(Bits::from_u64(item.ws, c.min(max_of(item.ws)))?);
        mech(&mut b, a, start, &shape)
    } else if let Some(plan) = tree_form(cfg, item) {
        is_tree = true;
        used_plan = Some(plan);
        let offset = i128::from(cfg.fault == Some(ShiftxFault::WrongOffset));
        let (root, used) = tree(
            &mut b,
            item,
            plan,
            offset,
            cfg.fault != Some(ShiftxFault::SkipClean),
        );
        let zero = Bits::zero(item.n);
        // The golden side holds the free values of the shift form whether or not a leaf of the
        // tree reads them, and a free value with no record is refused there (`SYN1715`): the
        // padding and, when the start can reach the width of the operand, the free value of a
        // start past it are each a record, `0` as the leaves read.
        let _ = (used.partial, used.past);
        records.push((Leaf::Pad(0), UndefValue::Const(zero.clone())));
        if item.ws >= 32 || (1u64 << item.ws) > u64::from(item.wa) {
            records.push((Leaf::High, UndefValue::Const(zero)));
        }
        root
    } else {
        let a = b.leaf(item.a, item.wa);
        let start = b.leaf(item.start, item.ws);
        mech(&mut b, a, start, &shape)
    };
    if cfg.fault == Some(ShiftxFault::DropRecord) {
        records.clear();
    }
    let built = b.finish(&[root]);
    let check = if cfg.evidence {
        Some((mechanical(item, &shape, used_plan)?, built.clone()))
    } else {
        None
    };
    Ok(Done {
        module: item.module,
        op: item.op,
        result: item.result,
        built,
        tag,
        records,
        anchor: item.anchor,
        idx: (item.start, item.ws),
        decoded: false,
        tree: is_tree,
        free_over_budget: item.free_over_budget,
        check,
        what: "extracts",
        spec: None,
    })
}

/// The rule of `expand_shiftx` for the generic expand driver.
#[derive(Clone, Copy, Debug)]
pub struct ShiftxGen {
    /// What the pass does.
    pub cfg: ShiftxCfg,
}

impl ExpandRule for ShiftxGen {
    fn phase(&self) -> &'static str {
        "expand_shiftx"
    }

    fn expand(&self, ir: &WordIr, module: WModuleId, op: OpId) -> Result<Done, Diagnostic> {
        let it = read_item(ir, module, op, self.cfg.free_search())?;
        expand_item(&self.cfg, &it)
    }
}

/// The pass `expand_shiftx`.
#[derive(Debug)]
pub struct ExpandShiftx {
    /// What the pass does.
    pub cfg: ShiftxCfg,
    /// The records of the last run, as rows of run 0 (the caller numbers the run).
    pub records: Vec<UndefRecord>,
    /// What the last run did (`decoded` counts the ops that took the tree).
    pub counts: ExpandCounts,
}

impl ExpandShiftx {
    /// The pass with `cfg`.
    #[must_use]
    pub fn with(cfg: ShiftxCfg) -> ExpandShiftx {
        ExpandShiftx {
            cfg,
            records: Vec::new(),
            counts: ExpandCounts::default(),
        }
    }

    /// The pass with the settings of the knobs: `synth.word.expand_shiftx.tree` and the
    /// self-check knob.
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    pub fn from_knobs(knobs: &sc_api::knob::KnobValues) -> Result<ExpandShiftx, Diagnostic> {
        let own = crate::knobs::ExpandShiftxKnobs::from_values(knobs)?;
        Ok(ExpandShiftx::with(ShiftxCfg {
            tree: own.tree,
            fault: None,
            evidence: crate::knobs::self_check_on(knobs)?,
            chunk: CHUNK,
            free_budget: FREE_BUDGET,
            golden: false,
        }))
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "expand_shiftx",
        "Expand each shiftx into a shift or a tree of selects",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_codes(&["SYN1704", "SYN1706", "SYN1707", "SYN1709", "WRD0140"])
    .with_metrics(&["free_search_over_budget"])
    .with_phases(&["expand_shiftx"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&["shiftx"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for ExpandShiftx {
    type Evidence = ExpandEvidence;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut WordSubject,
        env: &mut Env,
    ) -> Result<ExpandEvidence, Diagnostic> {
        self.records.clear();
        self.counts = ExpandCounts::default();
        if let Some(d) = check_stage(&subject.ir, Stage::Expand).into_iter().next() {
            return Err(d);
        }
        let cfg = self.cfg;
        let cost = crate::rewrite::ExpandCost::new(move |ir, op| op_cost(&cfg, ir, op));
        let mut target =
            ExpandTarget::new(subject.ir.clone(), self.cfg.chunk, OpKind::Shiftx, cost);
        let generator = RuleGen {
            rule: ShiftxGen { cfg: self.cfg },
        };
        run_round(
            &mut target,
            &generator,
            &env.live,
            None,
            &RoundCfg::default(),
        )
        .map_err(|mut d| d.swap_remove(0))?;
        let (ir, out) = target.finish()?;
        if let Some(d) = check_stage(&ir, Stage::ExpandShiftx).into_iter().next() {
            return Err(d);
        }
        subject.ir = ir;
        self.counts = out.counts;
        self.records = out.records;
        env.events.metric(
            None,
            "synth.expand_shiftx.free_search_over_budget",
            f64::from(self.counts.free_over_budget),
        );
        Ok(ExpandEvidence { items: out.items })
    }
}
