//! Sharing of comparators across the arms of a select: a Word IR pass.
//!
//! A `onehot_mux` (or a `mux`) whose arms are computed by the same cones, each arm differing
//! only by a small field of the select, holds one comparator for each arm and each mode, such as
//! the address match of a protection unit: `s = mux(mode == 1, A[r-1], A[r])` read by an `eq`, a
//! `ugt` and a `ult`. Where arm `i` is selected, the field has the values that its condition
//! allows, so the cone of the arm is a cone of fewer ops. The pass finds those cones and the
//! comparators that they share.
//!
//! 1. Facts. The select of a `onehot_mux` is a `concat` of one-bit conditions, the condition of
//!    data operand `i` being the bit `i`. A conjunct (an operand of a one-bit `and`, flattened) of
//!    a condition that is an `icmp eq`/`ne` of a field with a constant, or a bit of a field or its
//!    `not`, bounds the field to a set of values. A field is a value up to its `slice` ops (the
//!    key of `narrow.rs`) of at most [`FIELD_BITS`] bits, so a set is a `u64` bitmask. The `1` arm
//!    of a `mux` has the conjuncts of its select; its `0` arm has the complement of the select
//!    when the select is one `eq` or `ne`.
//! 2. Specialising. The arm is cloned through the values that depend on the field, which
//!    are folded where the set decides them: a `mux` whose select is decided takes its arm, an
//!    `eq`/`ne` of the field with a constant is a constant when no value or every value of the
//!    set matches it, a field with one value is that constant, and an `and`, `or`, `concat`,
//!    `slice`, `not`, `zext` or `icmp` of constants folds to one. A value that does not depend on
//!    the field is shared as it is. Values are hashed by (kind, attributes, operands), so equal
//!    clones are one op. An arm that folds nothing, or that needs more than [`ARM_CLONES`] new
//!    ops, is left as it is, and a module has [`MODULE_CLONES`] clones at most. The original
//!    ops lose their reader, and are removed once nothing reads them. Each step is exact: where
//!    the condition of the arm holds, the field is in the set and the clone equals the original;
//!    where it does not hold, the select takes another arm (the evaluator reads a select that is
//!    not one-hot as unknown), so the arm is not seen.
//! 3. Identities. `or(eq(a, b), ugt(a, b))` is `uge(a, b)`, and `or(eq, ult)` is `ule`
//!    (also with the operands swapped, which turns `ugt` into `ult`).
//! 4. Sharing. An unsigned compare is `ult(x, y)` or its complement: `ugt(a, b) = ult(b, a)`,
//!    `uge(a, b) = not ult(a, b)`, `ule(a, b) = not ult(b, a)`. The compares of one module with
//!    the same `(x, y)` (operands up to `slice` ops) are one `ult` and one `not`; the lowering
//!    makes one carry chain for `uge` and `ult` of the same operands, so that is one arithmetic
//!    region instead of two.
//!
//! The arithmetic marks. The regions of a comparator are made by the lowering (one region of
//! kind `CarryOut` for each `icmp` it lowers), from the op that survives; a duplicate that this
//! pass removes never reaches the Bit IR, so it has no region to dissolve. An op with a datapath
//! region tag is left alone: it is never cloned (an arm stops at it), replaced or removed as a
//! duplicate, and so is every arithmetic op (`add`, `sub`, `mul`, `neg`, the divisions and the
//! shifts), tagged or not, because the lowering opens a region for each of them and a clone
//! would be a second op for it. The ops the pass makes carry no tag.
//!
//! Comparators of two instances of one module are never shared: the pass works on the ops of one
//! module and never reads through an instance.
//!
//! Cost: the pass is serial, one module at a time, because the edits go to the shared columns
//! of the Word IR (`narrow.rs` and `controls.rs` are serial for the same reason). It reads each
//! module once (the use counts and the hash of its ops), and an arm costs at most
//! [`ARM_VISITS`] values; the work is the size of the module plus the arms it specialises. A
//! module with no `icmp` and no select is not read at all.

#![allow(
    clippy::many_single_char_names,
    reason = "a, b are compare operands, x, y the canonical pair, w a width, c a constant"
)]

use std::collections::{BTreeMap, HashMap, HashSet};

use sc_api::diag::Diagnostic;
use sc_kernel::Env;
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{Bits, OpId, OpKind, OpSpec, Pred, ValueId, WModuleId, WordIr};

use crate::codes::SYN0001;
use crate::narrow::{Key, conjuncts, constant, key, result};
use crate::word::WordSubject;

/// The widest field that a fact bounds, in bits: a set of values is a `u64` bitmask.
pub const FIELD_BITS: u32 = 6;
/// The most new ops of one arm.
pub const ARM_CLONES: usize = 512;
/// The most new ops of one module.
pub const MODULE_CLONES: usize = 1 << 16;
/// The most values that one arm visits.
pub const ARM_VISITS: usize = 4096;
/// The deepest operand chain that an arm follows.
const DEPTH: u32 = 64;
/// The most conjuncts of one condition.
const CONJUNCTS: usize = 64;

/// What [`share_comparators`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShareCounts {
    /// Arms (operands of a `onehot_mux` or `mux`) that were specialised.
    pub arms: u32,
    /// Values folded to a constant or to one operand.
    pub folds: u32,
    /// Arms left as they are because they exceeded a budget.
    pub over_budget: u32,
    /// `or` of a compare and its equality that became one compare.
    pub or_pairs: u32,
    /// Compares that became another compare or its complement.
    pub shared: u32,
    /// Ops removed because nothing read them.
    pub removed: u32,
}

type SKey = (u8, [u32; 2], Vec<u32>, u32);
type CmpKey = ((u32, u32, u32), (u32, u32, u32));

/// The set of values of a field of `w` bits, all of them.
fn full(w: u32) -> u64 {
    if w >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << w)) - 1
    }
}

/// The two 32-bit words of a constant of at most 64 bits, low first.
fn words(v: u64) -> [u32; 2] {
    [
        u32::try_from(v & 0xFFFF_FFFF).unwrap_or(0),
        u32::try_from(v >> 32).unwrap_or(0),
    ]
}

fn mask_of(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }
}

/// Kinds that an op may be removed from when nothing reads it, and that are hashed. Every kind
/// is listed, so a new kind is a compile error here.
fn is_pure(k: OpKind) -> bool {
    match k {
        OpKind::Const
        | OpKind::Add
        | OpKind::Sub
        | OpKind::Mul
        | OpKind::DivU
        | OpKind::DivS
        | OpKind::ModU
        | OpKind::ModS
        | OpKind::Neg
        | OpKind::And
        | OpKind::Or
        | OpKind::Xor
        | OpKind::Not
        | OpKind::AndR
        | OpKind::OrR
        | OpKind::XorR
        | OpKind::Icmp
        | OpKind::Shl
        | OpKind::ShrU
        | OpKind::ShrS
        | OpKind::Slice
        | OpKind::Concat
        | OpKind::Replicate
        | OpKind::Zext
        | OpKind::Sext
        | OpKind::Mux
        | OpKind::OnehotMux => true,
        OpKind::Input
        | OpKind::Output
        | OpKind::DontCare
        | OpKind::Tristate
        | OpKind::Reg
        | OpKind::Latch
        | OpKind::ClockGate
        | OpKind::Inst => false,
    }
}

/// Kinds of the arithmetic marks: the lowering opens a region for each of them, so a clone of
/// one would have a second op for the region. An arm is never cloned through them.
fn is_arith(k: OpKind) -> bool {
    matches!(
        k,
        OpKind::Add
            | OpKind::Sub
            | OpKind::Mul
            | OpKind::DivU
            | OpKind::DivS
            | OpKind::ModU
            | OpKind::ModS
            | OpKind::Neg
            | OpKind::Shl
            | OpKind::ShrU
            | OpKind::ShrS
    )
}

fn pairs_key(ir: &WordIr, v: ValueId) -> (u32, u32, u32) {
    let k = key(ir, v);
    (k.base.raw(), k.low, k.width)
}

/// A bound that a condition puts on a field: the field and the set of its values.
type Fact = (Key, u64);

/// The fact that the one-bit value `c` gives when it is 1, if it is one.
fn fact_of_conj(ir: &WordIr, c: ValueId) -> Option<Fact> {
    let op = ir.value_op(c);
    match ir.op_kind(op) {
        OpKind::Icmp => {
            let pred = ir.icmp_pred(op)?;
            if !matches!(pred, Pred::Eq | Pred::Ne) {
                return None;
            }
            let args = ir.op_args(op);
            let (x, k) = match (constant(ir, args[0]), constant(ir, args[1])) {
                (None, Some(k)) => (args[0], k),
                (Some(k), None) => (args[1], k),
                _ => return None,
            };
            let w = ir.value_width(x);
            if w > FIELD_BITS || k >= 1u64 << w {
                return None;
            }
            let one = 1u64 << k;
            let set = if pred == Pred::Eq {
                one
            } else {
                full(w) & !one
            };
            Some((key(ir, x), set))
        }
        OpKind::Not if ir.value_width(c) == 1 => {
            let a = ir.op_args(op)[0];
            fact_of_conj(ir, a).map(|(k, s)| (k, full(k.width) & !s))
        }
        OpKind::Slice if ir.value_width(c) == 1 => Some((key(ir, c), 0b10)),
        _ => None,
    }
}

/// The facts of the conjuncts of `cond` (or of its complement when `negate`: only when it is
/// one conjunct), a set for each field. `None` when the facts contradict each other.
fn facts_of(ir: &WordIr, cond: ValueId, negate: bool) -> Option<Vec<Fact>> {
    let mut budget = CONJUNCTS;
    let mut cs = Vec::new();
    conjuncts(ir, cond, &mut budget, &mut cs);
    if negate && cs.len() != 1 {
        return Some(Vec::new());
    }
    let mut by: BTreeMap<(u32, u32, u32), Fact> = BTreeMap::new();
    for c in cs {
        let Some((k, mut s)) = fact_of_conj(ir, c) else {
            continue;
        };
        if negate {
            s = full(k.width) & !s;
        }
        let e = by
            .entry((k.base.raw(), k.low, k.width))
            .or_insert((k, full(k.width)));
        e.1 &= s;
        if e.1 == 0 {
            return None;
        }
    }
    Some(by.into_values().collect())
}

/// What one arm reads and made.
struct Arm {
    facts: Vec<Fact>,
    memo: HashMap<u32, ValueId>,
    touch: HashMap<u32, bool>,
    made: Vec<OpId>,
    folds: u32,
    visits: usize,
    over: bool,
}

struct Work<'a> {
    ir: &'a mut WordIr,
    m: WModuleId,
    uses: HashMap<u32, u32>,
    strash: HashMap<SKey, ValueId>,
    candidates: Vec<ValueId>,
    /// The ordering compares that read the same operand pair, as `share` groups them.
    cmp_keys: HashSet<CmpKey>,
    /// Set by `build` when a compare joins one that the module has.
    joined: bool,
    made_total: usize,
    counts: &'a mut ShareCounts,
}

fn bad(what: &str) -> Diagnostic {
    Diagnostic::new(SYN0001, format!("share_comparators: {what}"))
}

impl Work<'_> {
    fn width(&self, v: ValueId) -> u32 {
        self.ir.value_width(v)
    }

    fn use_count(&self, v: ValueId) -> u32 {
        self.uses.get(&v.raw()).copied().unwrap_or(0)
    }

    fn skey(&self, op: OpId) -> Option<SKey> {
        let k = self.ir.op_kind(op);
        if !is_pure(k) || self.ir.op_results(op).len() != 1 {
            return None;
        }
        let v = result(self.ir, op);
        let w = self.width(v);
        if k == OpKind::Const {
            let c = constant(self.ir, v)?;
            return Some((k.code(), words(c), Vec::new(), w));
        }
        let args = self.ir.op_args(op).iter().map(|a| a.raw()).collect();
        Some((k.code(), self.ir.op_attr(op), args, w))
    }

    /// The pair of operands that an ordering compare stands for, and whether it is the complement
    /// of the `ult` of that pair.
    fn canon(&self, pred: Pred, a: ValueId, b: ValueId) -> Option<(CmpKey, bool)> {
        let (x, y, neg) = match pred {
            Pred::Ult => (a, b, false),
            Pred::Ugt => (b, a, false),
            Pred::Uge => (a, b, true),
            Pred::Ule => (b, a, true),
            _ => return None,
        };
        Some(((pairs_key(self.ir, x), pairs_key(self.ir, y)), neg))
    }

    fn index(&mut self) {
        let ops = self.ir.ops_of(self.m);
        for op in &ops {
            for a in self.ir.op_args(*op) {
                *self.uses.entry(a.raw()).or_insert(0) += 1;
            }
        }
        for op in ops {
            if let Some(k) = self.skey(op) {
                self.strash.entry(k).or_insert_with(|| result(self.ir, op));
            }
            if let Some(p) = self.ir.icmp_pred(op)
                && self.use_count(result(self.ir, op)) > 0
            {
                let a = self.ir.op_args(op);
                if let Some((k, _)) = self.canon(p, a[0], a[1]) {
                    self.cmp_keys.insert(k);
                }
            }
        }
    }

    /// An op of the given shape: an existing equal one, else a new one.
    fn build(
        &mut self,
        kind: OpKind,
        attr: [u32; 2],
        args: &[ValueId],
        width: u32,
        made: &mut Vec<OpId>,
    ) -> Result<ValueId, Diagnostic> {
        let k: SKey = (
            kind.code(),
            attr,
            args.iter().map(|a| a.raw()).collect(),
            width,
        );
        let ord = (kind == OpKind::Icmp)
            .then(|| Pred::from_code(attr[0]))
            .flatten()
            .and_then(|p| self.canon(p, args[0], args[1]));
        let joins = ord.is_some_and(|(ck, _)| self.cmp_keys.contains(&ck));
        if let Some(v) = self.strash.get(&k)
            && self.ir.is_alive(self.ir.value_op(*v))
        {
            self.joined |= ord.is_some();
            return Ok(*v);
        }
        self.joined |= joins;
        let spec = match kind {
            OpKind::Icmp => OpSpec::Icmp {
                pred: Pred::from_code(attr[0]).ok_or_else(|| bad("unknown predicate"))?,
                a: args[0],
                b: args[1],
            },
            OpKind::Slice => OpSpec::Slice {
                a: args[0],
                low: attr[0],
                width,
            },
            OpKind::Replicate => OpSpec::Replicate {
                a: args[0],
                count: attr[0],
            },
            OpKind::Zext | OpKind::Sext => OpSpec::Ext {
                kind,
                a: args[0],
                width,
            },
            OpKind::Mux => OpSpec::Mux {
                sel: args[0],
                t: args[1],
                f: args[2],
            },
            OpKind::OnehotMux => OpSpec::OnehotMux {
                sel: args[0],
                data: &args[1..],
            },
            _ => OpSpec::Nary { kind, args },
        };
        let op = self.ir.add_op(self.m, spec, None, None)?;
        for a in args {
            *self.uses.entry(a.raw()).or_insert(0) += 1;
        }
        made.push(op);
        self.made_total += 1;
        let v = result(self.ir, op);
        self.strash.insert(k, v);
        Ok(v)
    }

    fn konst(&mut self, width: u32, val: u64, made: &mut Vec<OpId>) -> Result<ValueId, Diagnostic> {
        let k: SKey = (OpKind::Const.code(), words(val), Vec::new(), width);
        if let Some(v) = self.strash.get(&k)
            && self.ir.is_alive(self.ir.value_op(*v))
        {
            return Ok(*v);
        }
        let bits = Bits::from_u64(width, val)?;
        let op = self.ir.add_op(self.m, OpSpec::Const(&bits), None, None)?;
        made.push(op);
        self.made_total += 1;
        let v = result(self.ir, op);
        self.strash.insert(k, v);
        Ok(v)
    }

    fn const_of(&self, v: ValueId) -> Option<u64> {
        if self.width(v) > 64 {
            return None;
        }
        constant(self.ir, v)
    }

    /// The values of `v` where the facts hold: the set and the width, when `v` is a field or
    /// a part of one.
    fn vals(&self, arm: &Arm, v: ValueId) -> Option<(u64, u32)> {
        let kv = key(self.ir, v);
        if kv.width > FIELD_BITS {
            return None;
        }
        for (kf, mask) in &arm.facts {
            if kv.base == kf.base && kv.low >= kf.low && kv.low + kv.width <= kf.low + kf.width {
                let sh = kv.low - kf.low;
                let m = mask_of(kv.width);
                let mut out = 0u64;
                for x in 0..(1u64 << kf.width) {
                    if mask >> x & 1 == 1 {
                        out |= 1u64 << ((x >> sh) & m);
                    }
                }
                return Some((out, kv.width));
            }
        }
        None
    }

    fn touches(&self, arm: &mut Arm, v: ValueId, depth: u32) -> bool {
        if let Some(t) = arm.touch.get(&v.raw()) {
            return *t;
        }
        arm.visits += 1;
        if arm.visits > ARM_VISITS {
            arm.over = true;
            return false;
        }
        let t = if depth == 0 {
            false
        } else if self.vals(arm, v).is_some() {
            true
        } else {
            let op = self.ir.value_op(v);
            // An op with a region tag is left alone too: a clone would be a second op of it.
            match self.ir.op_kind(op) {
                _ if self.ir.op_dp_region(op).is_some() => false,
                k if !is_pure(k) || is_arith(k) => false,
                OpKind::Const => false,
                _ => {
                    let args = self.ir.op_args(op);
                    args.into_iter().any(|a| self.touches(arm, a, depth - 1))
                }
            }
        };
        arm.touch.insert(v.raw(), t);
        t
    }

    fn spec(&mut self, arm: &mut Arm, v: ValueId) -> Result<ValueId, Diagnostic> {
        if let Some(r) = arm.memo.get(&v.raw()) {
            return Ok(*r);
        }
        let out = self.spec_inner(arm, v)?;
        arm.memo.insert(v.raw(), out);
        Ok(out)
    }

    fn spec_inner(&mut self, arm: &mut Arm, v: ValueId) -> Result<ValueId, Diagnostic> {
        let w = self.width(v);
        if let Some((set, vw)) = self.vals(arm, v) {
            if set.is_power_of_two() && vw == w {
                arm.folds += 1;
                return self.konst(w, u64::from(set.trailing_zeros()), &mut arm.made);
            }
            return Ok(v);
        }
        if !self.touches(arm, v, DEPTH) {
            return Ok(v);
        }
        if arm.made.len() > ARM_CLONES {
            arm.over = true;
            return Ok(v);
        }
        let op = self.ir.value_op(v);
        let kind = self.ir.op_kind(op);
        let args = self.ir.op_args(op);
        if kind == OpKind::Icmp
            && let Some(p) = self.ir.icmp_pred(op)
            && matches!(p, Pred::Eq | Pred::Ne)
        {
            for (x, c) in [(args[0], args[1]), (args[1], args[0])] {
                if let (Some((set, vw)), Some(k)) = (self.vals(arm, x), self.const_of(c))
                    && vw == self.width(x)
                {
                    let hit = k < (1u64 << vw) && set >> k & 1 == 1;
                    let verdict = if !hit {
                        Some(false)
                    } else if set.is_power_of_two() {
                        Some(true)
                    } else {
                        None
                    };
                    if let Some(eq) = verdict {
                        arm.folds += 1;
                        return self.konst(1, u64::from(eq == (p == Pred::Eq)), &mut arm.made);
                    }
                }
            }
        }
        if kind == OpKind::Mux {
            let s = self.spec(arm, args[0])?;
            if let Some(c) = self.const_of(s) {
                arm.folds += 1;
                return self.spec(arm, if c == 1 { args[1] } else { args[2] });
            }
        }
        let mut new_args = Vec::with_capacity(args.len());
        for a in &args {
            new_args.push(self.spec(arm, *a)?);
        }
        if new_args == args {
            return Ok(v);
        }
        self.fold_or_build(arm, op, kind, &new_args)
    }

    fn fold_or_build(
        &mut self,
        arm: &mut Arm,
        op: OpId,
        kind: OpKind,
        args: &[ValueId],
    ) -> Result<ValueId, Diagnostic> {
        let w = self.width(result(self.ir, op));
        let attr = self.ir.op_attr(op);
        let consts: Vec<Option<u64>> = args.iter().map(|a| self.const_of(*a)).collect();
        let widths: Vec<u32> = args.iter().map(|a| self.width(*a)).collect();
        if w <= 64 && consts.iter().all(Option::is_some) {
            let cs: Vec<u64> = consts.iter().map(|c| c.unwrap_or(0)).collect();
            if let Some(val) = eval_small(kind, attr, &cs, &widths, w) {
                arm.folds += 1;
                return self.konst(w, val, &mut arm.made);
            }
        }
        if kind == OpKind::Or
            && args.len() == 2
            && let Some((merged, x, y)) = self.pair_merge(args[0], args[1])
        {
            arm.folds += 1;
            return self.build(
                OpKind::Icmp,
                [u32::from(merged.code()), 0],
                &[x, y],
                1,
                &mut arm.made,
            );
        }
        let ones = if w <= 64 { Some(mask_of(w)) } else { None };
        match kind {
            OpKind::And | OpKind::Or => {
                let (absorb, unit) = if kind == OpKind::And {
                    (Some(0u64), ones)
                } else {
                    (ones, Some(0u64))
                };
                if w <= 64 {
                    if consts.contains(&absorb) {
                        arm.folds += 1;
                        return self.konst(w, absorb.unwrap_or(0), &mut arm.made);
                    }
                    let keep: Vec<ValueId> = args
                        .iter()
                        .zip(&consts)
                        .filter(|(_, c)| **c != unit)
                        .map(|(a, _)| *a)
                        .collect();
                    if keep.len() < args.len() {
                        arm.folds += 1;
                        return match keep.len() {
                            0 => self.konst(w, unit.unwrap_or(0), &mut arm.made),
                            1 => Ok(keep[0]),
                            _ => self.build(kind, attr, &keep, w, &mut arm.made),
                        };
                    }
                }
            }
            OpKind::Mux if args[1] == args[2] => {
                arm.folds += 1;
                return Ok(args[1]);
            }
            _ => {}
        }
        self.build(kind, attr, args, w, &mut arm.made)
    }

    /// Specialises operand `idx` of `owner` under `facts`. Returns whether it changed.
    fn specialise(&mut self, owner: OpId, idx: u32, facts: Vec<Fact>) -> Result<(), Diagnostic> {
        if facts.is_empty() || self.made_total > MODULE_CLONES {
            return Ok(());
        }
        let old = self.ir.op_args(owner)[idx as usize];
        let mut arm = Arm {
            facts,
            memo: HashMap::new(),
            touch: HashMap::new(),
            made: Vec::new(),
            folds: 0,
            visits: 0,
            over: false,
        };
        self.joined = false;
        let new = self.spec(&mut arm, old)?;
        for op in &arm.made {
            self.candidates.push(result(self.ir, *op));
        }
        // An arm is changed only to join a compare that the module has: a clone that shares
        // nothing makes the module larger, as a clone of an equality of another mode does.
        if arm.over || arm.folds == 0 || new == old || !self.joined {
            if arm.over {
                self.counts.over_budget += 1;
            }
            for op in &arm.made {
                if let Some(k) = self.skey(*op) {
                    let v = result(self.ir, *op);
                    if self.strash.get(&k) == Some(&v) {
                        self.strash.remove(&k);
                    }
                }
            }
            return Ok(());
        }
        self.ir.set_arg(owner, idx, new)?;
        self.drop_use(old);
        *self.uses.entry(new.raw()).or_insert(0) += 1;
        self.counts.arms += 1;
        self.counts.folds += arm.folds;
        Ok(())
    }

    fn drop_use(&mut self, v: ValueId) {
        let c = self.uses.entry(v.raw()).or_insert(1);
        *c = c.saturating_sub(1);
        if *c == 0 {
            self.candidates.push(v);
        }
    }

    fn arms(&mut self, ops: &[OpId]) -> Result<(), Diagnostic> {
        for op in ops {
            let args = self.ir.op_args(*op);
            match self.ir.op_kind(*op) {
                OpKind::OnehotMux => {
                    let sop = self.ir.value_op(args[0]);
                    if self.ir.op_kind(sop) != OpKind::Concat {
                        continue;
                    }
                    let parts = self.ir.op_args(sop);
                    let n = u32::try_from(args.len())
                        .unwrap_or(u32::MAX)
                        .saturating_sub(1);
                    let mut off = 0u32;
                    for part in parts.iter().rev() {
                        let w = self.width(*part);
                        if w == 1
                            && off < n
                            && let Some(facts) = facts_of(self.ir, *part, false)
                        {
                            self.specialise(*op, off + 1, facts)?;
                        }
                        off += w;
                    }
                }
                OpKind::Mux => {
                    if let Some(f) = facts_of(self.ir, args[0], false) {
                        self.specialise(*op, 1, f)?;
                    }
                    if let Some(f) = facts_of(self.ir, args[0], true) {
                        self.specialise(*op, 2, f)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// `or(eq(x, y), ord(x, y))` is `uge`/`ule` of the pair: the predicate and the operands of
    /// `ord`, when `a` and `b` are such a pair.
    fn pair_merge(&self, a: ValueId, b: ValueId) -> Option<(Pred, ValueId, ValueId)> {
        let (a, b) = (self.ir.value_op(a), self.ir.value_op(b));
        if self.ir.op_dp_region(a).is_some() || self.ir.op_dp_region(b).is_some() {
            return None;
        }
        let (pa, pb) = (self.ir.icmp_pred(a)?, self.ir.icmp_pred(b)?);
        let (eq, ord, p) = match (pa, pb) {
            (Pred::Eq, p) => (a, b, p),
            (p, Pred::Eq) => (b, a, p),
            _ => return None,
        };
        let ea = self.ir.op_args(eq);
        let oa = self.ir.op_args(ord);
        let (ek0, ek1) = (key(self.ir, ea[0]), key(self.ir, ea[1]));
        let (ok0, ok1) = (key(self.ir, oa[0]), key(self.ir, oa[1]));
        // Equality is symmetric: the pair may be read in either order, and `p` stays the
        // predicate of `ord` on its own operands.
        if !(ek0 == ok0 && ek1 == ok1 || ek0 == ok1 && ek1 == ok0) {
            return None;
        }
        let merged = match p {
            Pred::Ugt | Pred::Uge => Pred::Uge,
            Pred::Ult | Pred::Ule => Pred::Ule,
            _ => return None,
        };
        Some((merged, oa[0], oa[1]))
    }

    fn or_pairs(&mut self, ops: &[OpId]) -> Result<(), Diagnostic> {
        let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        for op in ops {
            if self.ir.op_kind(*op) != OpKind::Or
                || self.ir.op_args(*op).len() != 2
                || self.ir.op_dp_region(*op).is_some()
            {
                continue;
            }
            let args = self.ir.op_args(*op);
            let Some((merged, x, y)) = self.pair_merge(args[0], args[1]) else {
                continue;
            };
            let mut made = Vec::new();
            let v = self.build(
                OpKind::Icmp,
                [u32::from(merged.code()), 0],
                &[x, y],
                1,
                &mut made,
            )?;
            for m in &made {
                self.candidates.push(result(self.ir, *m));
            }
            map.insert(result(self.ir, *op), v);
        }
        self.counts.or_pairs += u32::try_from(map.len()).unwrap_or(u32::MAX);
        self.replace(&map)
    }

    fn replace(&mut self, map: &BTreeMap<ValueId, ValueId>) -> Result<(), Diagnostic> {
        if map.is_empty() {
            return Ok(());
        }
        self.ir.replace_uses_map(map)?;
        for (old, new) in map {
            let c = self.uses.remove(&old.raw()).unwrap_or(0);
            *self.uses.entry(new.raw()).or_insert(0) += c;
            self.candidates.push(*old);
        }
        Ok(())
    }

    /// One `ult` of equal operands, and the complement.
    fn share(&mut self) -> Result<(), Diagnostic> {
        type G = ((u32, u32, u32), (u32, u32, u32));
        struct M {
            op: OpId,
            x: ValueId,
            y: ValueId,
            neg: bool,
        }
        let mut groups: BTreeMap<G, Vec<M>> = BTreeMap::new();
        for op in self.ir.ops_of(self.m) {
            if self.ir.op_kind(op) != OpKind::Icmp || self.use_count(result(self.ir, op)) == 0 {
                continue;
            }
            let Some(p) = self.ir.icmp_pred(op) else {
                continue;
            };
            // A tagged compare keeps its region: it is neither replaced nor a stand-in.
            if self.ir.op_dp_region(op).is_some() {
                continue;
            }
            let a = self.ir.op_args(op);
            let (x, y, neg) = match p {
                Pred::Ult => (a[0], a[1], false),
                Pred::Ugt => (a[1], a[0], false),
                Pred::Uge => (a[0], a[1], true),
                Pred::Ule => (a[1], a[0], true),
                _ => continue,
            };
            groups
                .entry((pairs_key(self.ir, x), pairs_key(self.ir, y)))
                .or_default()
                .push(M { op, x, y, neg });
        }
        let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        for (_, members) in groups {
            if members.len() < 2 {
                continue;
            }
            let mut made = Vec::new();
            let rep = if let Some(m) = members.iter().find(|m| !m.neg) {
                result(self.ir, m.op)
            } else {
                let lt = u32::from(Pred::Ult.code());
                self.build(
                    OpKind::Icmp,
                    [lt, 0],
                    &[members[0].x, members[0].y],
                    1,
                    &mut made,
                )?
            };
            let mut inv: Option<ValueId> = None;
            for m in &members {
                let own = result(self.ir, m.op);
                if own == rep {
                    continue;
                }
                let to = if m.neg {
                    if let Some(i) = inv {
                        i
                    } else {
                        let i = self.build(OpKind::Not, [0, 0], &[rep], 1, &mut made)?;
                        inv = Some(i);
                        i
                    }
                } else {
                    rep
                };
                map.insert(own, to);
            }
            for m in &made {
                self.candidates.push(result(self.ir, *m));
            }
        }
        self.counts.shared += u32::try_from(map.len()).unwrap_or(u32::MAX);
        self.replace(&map)
    }

    /// Removes the ops that nothing reads any more.
    fn sweep(&mut self) -> Result<(), Diagnostic> {
        let mut dead: Vec<OpId> = Vec::new();
        let mut seen: HashSet<u32> = HashSet::new();
        let mut stack = std::mem::take(&mut self.candidates);
        while let Some(v) = stack.pop() {
            if self.use_count(v) > 0 {
                continue;
            }
            let op = self.ir.value_op(v);
            if !self.ir.is_alive(op)
                || !is_pure(self.ir.op_kind(op))
                || self.ir.op_results(op).len() != 1
                || !seen.insert(op.raw())
            {
                continue;
            }
            dead.push(op);
            for a in self.ir.op_args(op) {
                let c = self.uses.entry(a.raw()).or_insert(1);
                *c = c.saturating_sub(1);
                if *c == 0 {
                    stack.push(a);
                }
            }
        }
        self.counts.removed += u32::try_from(dead.len()).unwrap_or(u32::MAX);
        if !dead.is_empty() {
            self.ir.kill_ops(&dead)?;
        }
        Ok(())
    }
}

/// The value of an op of constants of at most 64 bits, when it is one of the folded kinds.
fn eval_small(kind: OpKind, attr: [u32; 2], c: &[u64], widths: &[u32], w: u32) -> Option<u64> {
    let m = mask_of(w);
    Some(match kind {
        OpKind::And => c.iter().fold(m, |x, y| x & y),
        OpKind::Or => c.iter().fold(0, |x, y| x | y),
        OpKind::Xor => c.iter().fold(0, |x, y| x ^ y),
        OpKind::Not => !c[0] & m,
        OpKind::Slice => (c[0] >> attr[0]) & m,
        OpKind::Zext => c[0],
        OpKind::Mux => {
            if c[0] == 1 {
                c[1]
            } else {
                c[2]
            }
        }
        OpKind::Concat => {
            let mut out = 0u64;
            for (v, wi) in c.iter().zip(widths) {
                out = if *wi >= 64 { *v } else { (out << wi) | v };
            }
            out & m
        }
        OpKind::Icmp => {
            let (a, b) = (c[0], c[1]);
            match Pred::from_code(attr[0])? {
                Pred::Eq => u64::from(a == b),
                Pred::Ne => u64::from(a != b),
                Pred::Ult => u64::from(a < b),
                Pred::Ule => u64::from(a <= b),
                Pred::Ugt => u64::from(a > b),
                Pred::Uge => u64::from(a >= b),
                _ => return None,
            }
        }
        _ => return None,
    })
}

fn share_module(ir: &mut WordIr, m: WModuleId, counts: &mut ShareCounts) -> Result<(), Diagnostic> {
    let ops = ir.ops_of(m);
    let selects = ops
        .iter()
        .any(|o| matches!(ir.op_kind(*o), OpKind::OnehotMux | OpKind::Mux));
    let compares = ops.iter().any(|o| ir.op_kind(*o) == OpKind::Icmp);
    if !compares
        || !selects
            && ops
                .iter()
                .filter(|o| ir.op_kind(**o) == OpKind::Icmp)
                .count()
                < 2
    {
        return Ok(());
    }
    let mut w = Work {
        ir,
        m,
        uses: HashMap::new(),
        strash: HashMap::new(),
        candidates: Vec::new(),
        cmp_keys: HashSet::new(),
        joined: false,
        made_total: 0,
        counts,
    };
    w.index();
    w.arms(&ops)?;
    let now = w.ir.ops_of(m);
    w.or_pairs(&now)?;
    w.sweep()?;
    w.share()?;
    w.sweep()
}

/// Specialises the arms of the selects of `word` and shares the compares of each module (see
/// the module documentation), and returns the new Word IR with the counts.
///
/// # Errors
/// A diagnostic of the Word IR edits, which only a fault of the pass can cause.
pub fn share_comparators(word: &WordIr) -> Result<(WordIr, ShareCounts), Diagnostic> {
    let mut ir = word.clone();
    let mut counts = ShareCounts::default();
    for m in ir.modules() {
        if ir.is_library(m) {
            continue;
        }
        share_module(&mut ir, m, &mut counts)?;
    }
    Ok((ir, counts))
}

/// The pass of [`share_comparators`] for the runner.
#[derive(Debug, Default)]
pub struct ShareComparators {
    /// What the last run did.
    pub counts: ShareCounts,
}

impl ShareComparators {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "share_comparators",
        "Share the comparators of the arms of a select and fold the ones a guard decides",
        IrKind::Word,
    )
    .with_parts(&[sc_api::fact::Fact::Word], &[sc_api::fact::Fact::Word])
    .with_knobs(&["synth"])
    .with_codes(&["SYN0001"])
    .with_facts(&[sc_api::fact::Fact::Word], &[], &[])
    .with_after(&["narrow_divisions"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for ShareComparators {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        let (ir, counts) = share_comparators(&subject.ir)?;
        subject.ir = ir;
        self.counts = counts;
        Ok(())
    }
}
