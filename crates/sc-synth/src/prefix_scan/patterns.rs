//! The prefix-AND and prefix-OR family at the op level: negation, increment, decrement, the
//! conditional negate and the absolute value, and the lowest-set-bit patterns.
//!
//! Each is a function of the prefix over the bits below a position (Warren, "Hacker's
//! Delight", ch. 2; Knuth, TAOCP 4A, 7.1.3). With `or_i = OR(x_j, j < i)`, `and_i = AND(x_j,
//! j < i)` and `nor_i = AND(!x_j, j < i)`:
//!
//! | pattern | bit `i` |
//! |---|---|
//! | `-x` | `x_i ^ or_i` |
//! | `x + 1` | `x_i ^ and_i` |
//! | `x - 1` | `x_i ^ nor_i` |
//! | `c ? -x : x` | `x_i ^ (c & or_i)` |
//! | `x & -x` | `x_i & !or_i` |
//! | `x & (x - 1)` | `x_i & or_i` |
//! | `x \| (x + 1)` | `x_i \| and_i` |
//! | `x ^ (x - 1)` | `nor_i` |
//! | `!x & (x - 1)` | `!x_i & nor_i` |
//!
//! [`find`] reads the ops of a module (by op kind and operand shape, read-only). A compound
//! pattern takes the op it is made of when nothing else reads that op; an op that something else
//! reads is also a hit of its own.

use std::collections::{BTreeMap, BTreeSet};

use craft_word::{OpId, OpKind, ValueId, WModuleId, WordIr};

/// What a pattern computes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PatternKind {
    /// `-x`.
    Neg,
    /// `x + 1`.
    Increment,
    /// `x - 1`.
    Decrement,
    /// `c ? -x : x`, also `(x ^ m) - m` with `m` the replicated `c`.
    CondNegate,
    /// The conditional negate whose condition is the sign bit of `x`.
    Abs,
    /// `x & -x`.
    IsolateLowest,
    /// `x & (x - 1)`.
    ClearLowest,
    /// `x | (x + 1)`.
    SetLowestClear,
    /// `x ^ (x - 1)`.
    MaskUpTo,
    /// `!x & (x - 1)`.
    MaskBelow,
}

impl PatternKind {
    /// Every kind.
    pub const ALL: [PatternKind; 10] = [
        PatternKind::Neg,
        PatternKind::Increment,
        PatternKind::Decrement,
        PatternKind::CondNegate,
        PatternKind::Abs,
        PatternKind::IsolateLowest,
        PatternKind::ClearLowest,
        PatternKind::SetLowestClear,
        PatternKind::MaskUpTo,
        PatternKind::MaskBelow,
    ];

    /// A short name for metrics.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            PatternKind::Neg => "neg",
            PatternKind::Increment => "increment",
            PatternKind::Decrement => "decrement",
            PatternKind::CondNegate => "cond_negate",
            PatternKind::Abs => "abs",
            PatternKind::IsolateLowest => "isolate_lowest",
            PatternKind::ClearLowest => "clear_lowest",
            PatternKind::SetLowestClear => "set_lowest_clear",
            PatternKind::MaskUpTo => "mask_up_to",
            PatternKind::MaskBelow => "mask_below",
        }
    }

    /// The prefix form of the pattern on the low `width` bits of `x` (at most 64) with the
    /// condition `cond` (read by the conditional kinds only): the table of the module
    /// documentation. This is the specification that a lowering to a prefix scan must meet.
    #[must_use]
    pub fn prefix_form(self, x: u64, cond: bool, width: u32) -> u64 {
        let (mut or_i, mut and_i, mut nor_i) = (false, true, true);
        let mut out = 0u64;
        for i in 0..width.min(64) {
            let xi = x >> i & 1 == 1;
            let bit = match self {
                PatternKind::Neg => xi ^ or_i,
                PatternKind::Increment => xi ^ and_i,
                PatternKind::Decrement => xi ^ nor_i,
                PatternKind::CondNegate | PatternKind::Abs => xi ^ (cond & or_i),
                PatternKind::IsolateLowest => xi && !or_i,
                PatternKind::ClearLowest => xi && or_i,
                PatternKind::SetLowestClear => xi || and_i,
                PatternKind::MaskUpTo => nor_i,
                PatternKind::MaskBelow => !xi && nor_i,
            };
            out |= u64::from(bit) << i;
            or_i |= xi;
            and_i &= xi;
            nor_i &= !xi;
        }
        out
    }
}

/// A recognised pattern.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    /// What it computes.
    pub kind: PatternKind,
    /// The op that makes the result.
    pub root: OpId,
    /// The operand `x`.
    pub x: ValueId,
    /// The condition of a conditional negate.
    pub cond: Option<ValueId>,
    /// Whether the result is `x` when `cond` is 1 and the negation when it is 0.
    pub cond_inverted: bool,
    /// The width in bits.
    pub width: u32,
    /// Whether an op of the pattern carries a datapath region tag or the array flag.
    pub marked: bool,
    /// Whether an inner op of the pattern has another reader.
    pub shared: bool,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Const {
    Zero,
    One,
    Ones,
}

struct View<'a> {
    ir: &'a WordIr,
    readers: BTreeMap<ValueId, u32>,
}

/// A simple op: its kind, operand and the op.
#[derive(Copy, Clone)]
struct Simple {
    kind: PatternKind,
    x: ValueId,
    op: OpId,
}

impl View<'_> {
    fn value_const(&self, v: ValueId) -> Option<Const> {
        let op = self.ir.value_op(v);
        if self.ir.op_kind(op) != OpKind::Const {
            return None;
        }
        let b = self.ir.const_bits(op);
        let w = b.width();
        if (0..w).all(|i| b.bit(i)) {
            return Some(if w == 1 { Const::One } else { Const::Ones });
        }
        if (0..w).all(|i| !b.bit(i)) {
            return Some(Const::Zero);
        }
        ((1..w).all(|i| !b.bit(i)) && b.bit(0)).then_some(Const::One)
    }

    fn producer(&self, v: ValueId, kind: OpKind) -> Option<OpId> {
        let op = self.ir.value_op(v);
        (self.ir.op_kind(op) == kind).then_some(op)
    }

    fn width(&self, op: OpId) -> u32 {
        self.ir
            .value_width(ValueId::new(self.ir.op_results(op).start))
    }

    /// The simple pattern that `op` is.
    fn simple(&self, op: OpId) -> Option<Simple> {
        let args = self.ir.op_args(op);
        let mk = |kind, x| Some(Simple { kind, x, op });
        match self.ir.op_kind(op) {
            OpKind::Neg => mk(PatternKind::Neg, args[0]),
            OpKind::Sub if self.value_const(args[0]) == Some(Const::Zero) => {
                mk(PatternKind::Neg, args[1])
            }
            OpKind::Sub => match self.value_const(args[1]) {
                Some(Const::One) => mk(PatternKind::Decrement, args[0]),
                Some(Const::Ones) => mk(PatternKind::Increment, args[0]),
                _ => None,
            },
            OpKind::Add if args.len() == 2 => {
                for (a, b) in [(args[0], args[1]), (args[1], args[0])] {
                    match self.value_const(b) {
                        Some(Const::One) => {
                            if let Some(n) = self.producer(a, OpKind::Not) {
                                return mk(PatternKind::Neg, self.ir.op_args(n)[0]);
                            }
                            return mk(PatternKind::Increment, a);
                        }
                        Some(Const::Ones) => return mk(PatternKind::Decrement, a),
                        _ => {}
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn simple_of(&self, v: ValueId) -> Option<Simple> {
        self.simple(self.ir.value_op(v))
    }

    fn only_reader(&self, v: ValueId) -> bool {
        self.readers.get(&v).copied().unwrap_or(0) <= 1
    }

    fn marked(&self, ops: &[OpId]) -> bool {
        ops.iter()
            .any(|o| self.ir.op_dp_region(*o).is_some() || self.ir.is_array_read(*o))
    }
}

struct Hit {
    kind: PatternKind,
    x: ValueId,
    cond: Option<(ValueId, bool)>,
    inner: Vec<Simple>,
}

impl View<'_> {
    /// The conditional negate that the `mux` `op` is.
    fn mux_hit(&self, op: OpId) -> Option<Hit> {
        let a = self.ir.op_args(op);
        let (sel, t, f) = (a[0], a[1], a[2]);
        for (neg, plain, inverted) in [(t, f, false), (f, t, true)] {
            if let Some(s) = self.simple_of(neg)
                && s.kind == PatternKind::Neg
                && s.x == plain
            {
                let sign = self.producer(sel, OpKind::Extract).is_some_and(|sl| {
                    self.ir.op_args(sl)[0] == plain
                        && self.ir.op_attr(sl)[0] + 1 == self.ir.value_width(plain)
                });
                let kind = if sign && !inverted {
                    PatternKind::Abs
                } else {
                    PatternKind::CondNegate
                };
                return Some(Hit {
                    kind,
                    x: plain,
                    cond: Some((sel, inverted)),
                    inner: vec![s],
                });
            }
        }
        None
    }

    /// The conditional negate `(x ^ m) - m` that the `sub` `op` is.
    fn sub_hit(&self, op: OpId) -> Option<Hit> {
        let a = self.ir.op_args(op);
        let rep = self.producer(a[1], OpKind::Replicate)?;
        let x_op = self.producer(a[0], OpKind::Xor)?;
        let xa = self.ir.op_args(x_op);
        if xa.len() != 2 || !xa.contains(&a[1]) {
            return None;
        }
        let x = if xa[0] == a[1] { xa[1] } else { xa[0] };
        let m = self.ir.op_args(rep)[0];
        (self.ir.value_width(m) == 1).then_some(Hit {
            kind: PatternKind::CondNegate,
            x,
            cond: Some((m, false)),
            inner: Vec::new(),
        })
    }

    /// The lowest-set-bit pattern of the two-operand `and`, `or` or `xor` `op`.
    fn bit_hit(&self, op: OpId) -> Option<Hit> {
        let a = self.ir.op_args(op);
        if a.len() != 2 {
            return None;
        }
        for (p, q) in [(a[0], a[1]), (a[1], a[0])] {
            let Some(s) = self.simple_of(q) else { continue };
            let (kind, x) = match (self.ir.op_kind(op), s.kind) {
                (OpKind::And, PatternKind::Neg) if s.x == p => (PatternKind::IsolateLowest, p),
                (OpKind::And, PatternKind::Decrement) if s.x == p => (PatternKind::ClearLowest, p),
                (OpKind::And, PatternKind::Decrement) => match self.producer(p, OpKind::Not) {
                    Some(n) if self.ir.op_args(n)[0] == s.x => (PatternKind::MaskBelow, s.x),
                    _ => continue,
                },
                (OpKind::Or, PatternKind::Increment) if s.x == p => {
                    (PatternKind::SetLowestClear, p)
                }
                (OpKind::Xor, PatternKind::Decrement) if s.x == p => (PatternKind::MaskUpTo, p),
                _ => continue,
            };
            return Some(Hit {
                kind,
                x,
                cond: None,
                inner: vec![s],
            });
        }
        None
    }
}

/// The patterns of module `m`, in op order.
#[must_use]
pub fn find(ir: &WordIr, m: WModuleId) -> Vec<Pattern> {
    let ops = ir.ops_of(m);
    let mut readers: BTreeMap<ValueId, u32> = BTreeMap::new();
    for op in &ops {
        for a in ir.op_args(*op) {
            *readers.entry(a).or_default() += 1;
        }
    }
    let view = View { ir, readers };
    let mut covered: BTreeSet<OpId> = BTreeSet::new();
    let mut found: Vec<Pattern> = Vec::new();
    for op in &ops {
        let hit = match ir.op_kind(*op) {
            OpKind::Mux => view.mux_hit(*op),
            OpKind::Sub => view.sub_hit(*op),
            OpKind::And | OpKind::Or | OpKind::Xor => view.bit_hit(*op),
            _ => None,
        };
        let Some(h) = hit else { continue };
        let mut involved = vec![*op];
        let mut shared = false;
        for s in &h.inner {
            let v = ValueId::new(ir.op_results(s.op).start);
            involved.push(s.op);
            if view.only_reader(v) {
                covered.insert(s.op);
            } else {
                shared = true;
            }
        }
        found.push(Pattern {
            kind: h.kind,
            root: *op,
            x: h.x,
            cond: h.cond.map(|c| c.0),
            cond_inverted: h.cond.is_some_and(|c| c.1),
            width: view.width(*op),
            marked: view.marked(&involved),
            shared,
        });
    }
    for op in &ops {
        if covered.contains(op) {
            continue;
        }
        if let Some(s) = view.simple(*op) {
            found.push(Pattern {
                kind: s.kind,
                root: *op,
                x: s.x,
                cond: None,
                cond_inverted: false,
                width: view.width(*op),
                marked: view.marked(&[*op]),
                shared: false,
            });
        }
    }
    found.sort_by_key(|p| p.root);
    found
}
