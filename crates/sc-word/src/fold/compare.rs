//! Rules 10, 11 and 12 of the canonicalization (issue #1618): decoders, minimum and maximum,
//! add and compare, and the lowering of shifts by a constant.
//!
//! - Rule 10, decoders. `extract(shl(1, x), i, 1)` is `eq(x, i)` (the shift of 1 by `x` has bit
//!   `i` set exactly when `x == i`, since `i` is below the width of the result). The shift
//!   amount has the width of the shifted value; a decoder of a narrower index reads `zext(x)`,
//!   and `eq_zext` makes the compare 0 for an `i` above its range. Every decoder output over `x` is then one `eq`, which value
//!   numbering merges and the lowering builds through shared predecoders.
//! - Rule 11, minimum and maximum. `mux(ult(p, q), p, q)` is the unsigned minimum and
//!   `mux(ult(p, q), q, p)` the maximum (`slt` for the signed ones). The other spellings are the
//!   same two forms through the canonical predicates and `mux_not_select`; the one compare of the
//!   pair is `ult(lo, hi)` with the lower node first, so a minimum and a maximum of one pair read
//!   one compare. Warren, "Hacker's Delight" (not held, not read).
//! - Rule 12a, `ult(a, b)` and `sub(a, b)` over the same operands read one subtract on one more
//!   bit, `d = sub(zext(a), zext(b))`: the difference is the low bits and the compare is the top
//!   bit (the borrow). The signed form extends with the sign and reads the sign of `d`, which
//!   is exact on `w + 1` bits (no overflow term). One carry chain instead of two.
//! - Rule 12b, `eq(add(a, b), k)`: the carry-free test of Cortadella and Llaberia (IEEE TC
//!   41(11), 1992, 1484-1488, DOI 10.1109/12.177318; not held, not read): per bit `a_i ^ b_i ^ k_i`
//!   must equal the carry into bit `i` of a sum equal to `k`, `(a_{i-1} & b_{i-1}) |
//!   ((a_{i-1} | b_{i-1}) & !k_{i-1})`, 0 at bit 0. It fires when the sum has no other reader; with
//!   another reader only under [`FoldFlag::AddEqShared`] (a timing rule).
//! - Rule 12c, `ult(add(zext(x), zext(y)), c)` where the sum does not wrap: the compare is the top
//!   bit of `x + y + !c + 1` on `w + 1` bits (a sum of four addends in carry-save form and one
//!   carry chain), when the sum has no other reader.
//! - Constant shifts. `shr_u` and `shr_s` by a constant are bit moves (a `concat` with zeros, a
//!   sign extension). A shift left by a constant stays: an addend tree reads it as a shifted
//!   addend.

use crate::bits::Bits;
use crate::ids::ValueId;
use crate::numbering::ValueKey;
use crate::op::{OpKind, Pred};

use super::{FoldGraph, NONE, Out, Rule, Term, zeros};

/// A fault that a test puts into one rule, so that the oracle must reject it. Never set outside
/// tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldMutation {
    /// Rule 10: the index of the decoder is one too high.
    DecoderOffByOne,
    /// Rule 10: any constant is taken as the base of the shift, not only 1.
    DecoderAnyBase,
    /// Rule 11: the operands of the compare swap and the arms do not.
    MinMaxArms,
    /// Rule 12a: the borrow is read from bit `w - 1`.
    BorrowLow,
    /// Rule 12b: `k` where the test has `not k`.
    AddEqPlainK,
    /// Rule 12c: the carry in `+ 1` is dropped.
    AddUltNoOne,
    /// Shifts by a constant: one bit too many.
    ShiftOff,
    /// Rule 6: the facts of an arm are the complement of the ones its condition gives.
    ArmComplement,
    /// `array_get` of an `array_create`: the element after the one asked for.
    ArrayGetCreateOffByOne,
    /// `array_get` of an `array_inject`: the injected element, whatever the indices.
    ArrayGetInjectAlwaysHit,
    /// `array_get`: an index past the last element wraps round, and so folds.
    ArrayGetWrapsIndex,
    /// `array_get` of an `array_create`: an `undef` element is taken too, so its value has a
    /// second reader.
    ArrayGetKeepsUndef,
    /// `array_get` of an `array_inject`: an `undef` injected value is taken too.
    ArrayGetInjectKeepsUndef,
    /// `array_get` of an `array_inject` that hits: the base array below the hit is not offered
    /// as a dead-op candidate.
    ArrayGetHitSkipsBase,
    /// `onehot_same`: the select of a group of equal entries is its first bit, not the `or`.
    OnehotSameFirst,
    /// `onehot_same`: the select need not be proved exclusive or total.
    OnehotSameUnproved,
    /// `onehot_pair`: the arms of the `mux` swap.
    OnehotPairSwap,
    /// `div_pow2_u`: the shift is one bit too many.
    DivPow2UOff,
    /// `mod_pow2_u`: one bit too many is kept.
    ModPow2UOff,
    /// `div_pow2_s`: the bias is dropped.
    DivPow2SNoBias,
    /// `div_pow2_s`: the shift is one bit too many.
    DivPow2SOff,
    /// `mod_pow2_s`: the bias is dropped.
    ModPow2SNoBias,
    /// `mod_pow2_s`: one bit too many is cleared.
    ModPow2SOff,
    /// `undef_arm` stays on although `NoUndefArm` is set.
    UndefOn,
}

/// One of the compare rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldFlag {
    /// Rule 6: specialise the arms of a select under its condition.
    Arms,
    /// Rule 10: `extract(shl(1, x), i, 1)` is `eq(x, i)`; shifts by a constant are bit moves.
    Decoders,
    /// Rule 11: one order of the operands of a minimum and a maximum.
    MinMax,
    /// Rule 12a: `ult`/`slt` and `sub` of one pair read one subtract.
    SubCompare,
    /// Rule 12b: `eq(add(a, b), k)` by the carry-free test, when the sum has one reader.
    AddEq,
    /// Rule 12b for a sum with other readers (timing).
    AddEqShared,
    /// Rule 12c: `ult(add(zext, zext), c)` as a borrow.
    AddUlt,
    /// The rule `undef_arm` (a free value that only a select reads takes the value of the other
    /// arm) is off. The sense is inverted: the default is the rule on, so every caller of
    /// `FoldOpts::default()` keeps it. A padding `undef` that a pass makes survives the fold
    /// when this is set.
    NoUndefArm,
}

impl FoldFlag {
    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// Which of the compare rules are on. The default is all off: the rules of before. The flag
/// `NoUndefArm` is the exception that is off by default and turns a rule that is always on, off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoldOpts {
    flags: u8,
    /// A fault for the tests of the rules.
    pub mutation: Option<FoldMutation>,
}

impl FoldOpts {
    /// Every rule of the area arm on (the timing arm of rule 12b stays off).
    #[must_use]
    pub const fn all() -> FoldOpts {
        FoldOpts {
            flags: FoldFlag::Arms.bit()
                | FoldFlag::Decoders.bit()
                | FoldFlag::MinMax.bit()
                | FoldFlag::SubCompare.bit()
                | FoldFlag::AddEq.bit()
                | FoldFlag::AddUlt.bit(),
            mutation: None,
        }
    }

    /// `self` with `flag` on or off.
    #[must_use]
    pub const fn with(mut self, flag: FoldFlag, on: bool) -> FoldOpts {
        if on {
            self.flags |= flag.bit();
        } else {
            self.flags &= !flag.bit();
        }
        self
    }

    /// `self` with the fault `m`.
    #[must_use]
    pub const fn mutated(mut self, m: FoldMutation) -> FoldOpts {
        self.mutation = Some(m);
        self
    }

    /// Whether `flag` is on.
    #[must_use]
    pub const fn has(self, flag: FoldFlag) -> bool {
        self.flags & flag.bit() != 0
    }
}

impl FoldGraph {
    /// Sets the rules that are on.
    pub fn set_opts(&mut self, opts: FoldOpts) {
        self.opts = opts;
    }

    pub(super) fn mutated(&self, m: FoldMutation) -> bool {
        self.opts.mutation == Some(m)
    }

    fn unsigned_of(&self, n: u32) -> Option<u64> {
        let b = self.cb(n)?;
        (b.width() <= 64).then(|| (0..b.width()).fold(0u64, |v, i| v | u64::from(b.bit(i)) << i))
    }

    /// Rule 10 on `extract(x, low, 1)`.
    pub(super) fn decoder_extract(&mut self, x: u32, low: u32, w: u32) -> Option<(Rule, Out)> {
        if !self.opts.has(FoldFlag::Decoders) || w != 1 || self.vk(x) != OpKind::Shl {
            return None;
        }
        let (one, amount) = (self.args[x as usize][0], self.args[x as usize][1]);
        if self.unsigned_of(one) != Some(1) && !self.mutated(FoldMutation::DecoderAnyBase) {
            return None;
        }
        // The shift amount has the width of the shifted value, so every index is in range; a
        // narrower amount is a zero extension, and `eq_zext` decides an index above it.
        let wx = self.w(amount);
        let mut index = u64::from(low);
        if self.mutated(FoldMutation::DecoderOffByOne) {
            index += 1;
        }
        if wx < 64 && index >= 1u64 << wx {
            return Some((Rule::DecoderExtract, Out::Const(zeros(1))));
        }
        let k = self.konst(Bits::from_u64(wx, index).ok()?);
        Some((
            Rule::DecoderExtract,
            Out::Term(Term::icmp(Pred::Eq, amount, k)),
        ))
    }

    /// Rule 11 on `mux(s, a, b)`.
    pub(super) fn min_max(&mut self, t: &Term) -> Option<(Rule, Out)> {
        if !self.opts.has(FoldFlag::MinMax) {
            return None;
        }
        let (s, a, b) = (t.args[0], t.args[1], t.args[2]);
        let c = self.as_op(s, OpKind::Icmp)?;
        let pred = Pred::from_code(self.attr[s as usize][0])?;
        if !matches!(pred, Pred::Ult | Pred::Slt) {
            return None;
        }
        let (p, q) = (c[0], c[1]);
        if !(a == p && b == q || a == q && b == p) || p <= q {
            return None;
        }
        let cmp = self.mk(Term::icmp(pred, q, p), None);
        let arms = if self.mutated(FoldMutation::MinMaxArms) {
            vec![cmp, a, b]
        } else {
            vec![cmp, b, a]
        };
        Some((
            Rule::MinMaxOrder,
            Out::Term(Term::nary(OpKind::Mux, t.width, arms)),
        ))
    }

    /// Rule 12b on `eq(a, b)` where one side is a two-operand `add`.
    pub(super) fn add_eq(&mut self, a: u32, b: u32) -> Option<(Rule, Out)> {
        if !self.opts.has(FoldFlag::AddEq) {
            return None;
        }
        for (s, k) in [(a, b), (b, a)] {
            let Some(ops) = self.as_op(s, OpKind::Add) else {
                continue;
            };
            if ops.len() != 2
                || self.readers[s as usize] > 1 && !self.opts.has(FoldFlag::AddEqShared)
                || self.cb(s).is_some()
            {
                continue;
            }
            let (x, y) = (ops[0], ops[1]);
            let w = self.w(s);
            let sum = Term::nary(OpKind::Xor, w, vec![x, y, k]);
            let g = self.mk(Term::nary(OpKind::And, w, vec![x, y]), None);
            let p = self.mk(Term::nary(OpKind::Or, w, vec![x, y]), None);
            let nk = if self.mutated(FoldMutation::AddEqPlainK) {
                k
            } else {
                self.mk(Term::not(w, k), None)
            };
            let pk = self.mk(Term::nary(OpKind::And, w, vec![p, nk]), None);
            let t = self.mk(Term::nary(OpKind::Or, w, vec![g, pk]), None);
            let carries = if w == 1 {
                self.konst(zeros(1))
            } else {
                let low = self.mk(Term::extract(t, 0, w - 1), None);
                let z = self.konst(zeros(1));
                self.mk(Term::nary(OpKind::Concat, w, vec![low, z]), None)
            };
            let sum = self.mk(sum, None);
            return Some((
                Rule::AddEqCarryFree,
                Out::Term(Term::icmp(Pred::Eq, sum, carries)),
            ));
        }
        None
    }

    /// Rule 12c on `ult(a, b)`.
    pub(super) fn add_ult(&mut self, a: u32, b: u32) -> Option<(Rule, Out)> {
        if !self.opts.has(FoldFlag::AddUlt) {
            return None;
        }
        let ops = self.as_op(a, OpKind::Add)?;
        let w = self.w(a);
        if ops.len() != 2 || self.readers[a as usize] > 1 || self.w(b) != w {
            return None;
        }
        let (x, y) = (ops[0], ops[1]);
        let (xi, yi) = (
            self.as_op(x, OpKind::Zext).map(|z| z[0])?,
            self.as_op(y, OpKind::Zext).map(|z| z[0])?,
        );
        // The sum is below 2^w when both operands are narrower than w.
        if self.w(xi) >= w || self.w(yi) >= w {
            return None;
        }
        let e = w + 1;
        let ext =
            |g: &mut FoldGraph, n: u32| g.mk(Term::new(OpKind::Zext, [0, 0], e, vec![n]), None);
        let (xe, ye, ce) = (ext(self, xi), ext(self, yi), ext(self, b));
        let nc = self.mk(Term::not(e, ce), None);
        let one = self
            .konst(Bits::from_u64(e, u64::from(!self.mutated(FoldMutation::AddUltNoOne))).ok()?);
        let sum = self.mk(Term::nary(OpKind::Add, e, vec![xe, ye, nc, one]), None);
        Some((Rule::AddUltBorrow, Out::Term(Term::extract(sum, w, 1))))
    }

    /// Shifts by a constant as bit moves.
    pub(super) fn const_shift(&mut self, t: &Term) -> Option<(Rule, Out)> {
        if !self.opts.has(FoldFlag::Decoders) || t.kind == OpKind::Shl {
            return None;
        }
        let (a, w) = (t.args[0], t.width);
        let c = self.unsigned_of(t.args[1])?;
        let signed = t.kind == OpKind::ShrS;
        if c >= u64::from(w) {
            return Some((
                Rule::ShiftConst,
                if signed {
                    let sign = self.mk(Term::extract(a, w - 1, 1), None);
                    Out::Term(Term::new(OpKind::Replicate, [w, 0], w, vec![sign]))
                } else {
                    Out::Const(zeros(w))
                },
            ));
        }
        let mut c = u32::try_from(c).ok()?;
        if self.mutated(FoldMutation::ShiftOff) && c + 1 < w {
            c += 1;
        }
        let hi = self.mk(Term::extract(a, c, w - c), None);
        let out = if signed {
            Term::new(OpKind::Sext, [0, 0], w, vec![hi])
        } else {
            let z = self.konst(zeros(c));
            Term::nary(OpKind::Concat, w, vec![z, hi])
        };
        Some((Rule::ShiftConst, Out::Term(out)))
    }

    /// Rule 12a: a compare and a subtract of one pair read one subtract on one more bit.
    pub(super) fn fuse_sub_compare(&mut self) {
        let live = self.live_nodes();
        let total = self.kind.len();
        for n in 0..total {
            let n32 = u32::try_from(n).unwrap_or(NONE);
            if self.fin(n32) != n32
                || !live[n]
                || self.frozen[n]
                || self.kind[n] != OpKind::Sub
                || self.args[n].len() != 2
            {
                continue;
            }
            let (a, b) = (self.fin(self.args[n][0]), self.fin(self.args[n][1]));
            let w = self.w(n32);
            for (pred, ext) in [(Pred::Ult, OpKind::Zext), (Pred::Slt, OpKind::Sext)] {
                let key = ValueKey::of_parts(
                    OpKind::Icmp,
                    [u32::from(pred.code()), 0],
                    1,
                    NONE,
                    vec![a, b],
                    Vec::new(),
                );
                let Some(c) = self.table.get(&key).map(ValueId::raw) else {
                    continue;
                };
                let ci = c as usize;
                if self.fin(c) != c
                    || ci >= live.len()
                    || !live[ci]
                    || self.frozen[ci]
                    || self.kind[ci] != OpKind::Icmp
                {
                    continue;
                }
                let e = w + 1;
                let ea = self.mk(Term::new(ext, [0, 0], e, vec![a]), None);
                let eb = self.mk(Term::new(ext, [0, 0], e, vec![b]), None);
                let d = self.mk(Term::nary(OpKind::Sub, e, vec![ea, eb]), None);
                let diff = self.mk(Term::extract(d, 0, w), None);
                let at = if self.mutated(FoldMutation::BorrowLow) {
                    w - 1
                } else {
                    w
                };
                let borrow = self.mk(Term::extract(d, at, 1), None);
                self.rep[n] = diff;
                self.rep[ci] = borrow;
                self.stats.fired[Rule::SubCompare as usize] += 1;
                break;
            }
        }
    }
}
