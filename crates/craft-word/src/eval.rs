//! The reference evaluator of the Word IR: the one interpreter that every pass and test
//! compares against.
//!
//! [`Evaluator`] evaluates the combinational ops of one module; [`eval_comb`] prepares one and
//! runs it once. Every value carries a care mask: a care bit of 0 marks a don't-care bit,
//! which `undef`, a division by zero, a `onehot_mux` whose select is not one-hot and a
//! `tristate` that is off produce, and which reaches the result bits it can change,
//! conservatively per op. [`refines`] is the one comparison of two values. The evaluator does
//! not cross instances and holds no state: module inputs and the results of `reg`, `latch`,
//! `clock_gate`, `memory` (its contents, `rows * width` bits with row 0 in the lowest bits) and
//! `inst` (and the outputs of a library module) are free values that the caller gives.
//! [`reg_next`], [`latch_next`], [`clock_gate_next`] and [`memory_next`] give the next state.
//!
//! Values of at most 64 bits are held in `u64`, wider ones in `BigUint`; both run the same
//! op code through the private `Word` trait.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "operands a, x, y with bits b and care c follow the arithmetic notation"
)]

use std::collections::BTreeSet;

#[path = "eval_parallel.rs"]
mod parallel;
pub use parallel::{
    LaneVal, Lanes, ParallelEvaluator, PlaneVals, latch_next_lanes, memory_next_lanes,
    reg_next_lanes,
};

use craft_api::diag::Diagnostic;
use num_bigint::{BigInt, BigUint, Sign};

use crate::bits::Bits;
use crate::codes::{WRD0102, WRD0103, WRD0104, WRD0109, WRD0301, WRD0302, WRD0303};
use crate::ids::{OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::op::{OpKind, Pred};

/// An evaluated value: its bits and its care mask, of the same width.
///
/// A care bit of 0 marks a don't-care bit; its bit in `bits` is 0. A value is checked against
/// a reference with [`refines`]: every bit that the reference cares about must be cared about
/// and equal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Val {
    /// The value bits; 0 where `care` is 0.
    pub bits: Bits,
    /// The care mask; bit 0 means don't-care.
    pub care: Bits,
}

impl Val {
    /// A value whose every bit is cared about.
    #[must_use]
    pub fn known(bits: Bits) -> Val {
        let care = BigUint::mask(bits.width()).to_bits(bits.width());
        Val { bits, care }
    }

    /// A value whose every bit is don't-care.
    #[must_use]
    pub fn undef(width: u32) -> Val {
        Val {
            bits: Bits::zero(width),
            care: Bits::zero(width),
        }
    }

    /// Whether every bit is cared about.
    #[must_use]
    pub fn is_known(&self) -> bool {
        BigUint::of_bits(&self.care) == BigUint::mask(self.care.width())
    }
}

/// Whether `implementation` refines `reference`: they have one width, and every bit that the
/// reference cares about is cared about by the implementation and has the same value. A bit
/// that the reference leaves open may be anything in the implementation.
///
/// This is the one comparison of evaluated values: a pass is correct when the value of each
/// output after it refines the value before it.
#[must_use]
pub fn refines(reference: &Val, implementation: &Val) -> bool {
    if reference.bits.width() != implementation.bits.width() {
        return false;
    }
    reference
        .care
        .words()
        .iter()
        .zip(reference.bits.words())
        .zip(
            implementation
                .care
                .words()
                .iter()
                .zip(implementation.bits.words()),
        )
        .all(|((rc, rb), (ic, ib))| rc & !ic == 0 && (rb ^ ib) & rc == 0)
}

/// The integer type of a value: `u64` for at most 64 bits, `BigUint` above. Results that
/// can pass the width are masked by the caller.
trait Word: Clone + PartialEq {
    fn zero() -> Self;
    fn one() -> Self;
    /// `2^w - 1`.
    fn mask(w: u32) -> Self;
    fn of_bits(b: &Bits) -> Self;
    fn to_bits(&self, w: u32) -> Bits;
    fn and(&self, o: &Self) -> Self;
    fn or(&self, o: &Self) -> Self;
    fn xor(&self, o: &Self) -> Self;
    /// Left shift; bits past the type are lost.
    fn shl(&self, s: u32) -> Self;
    fn shr(&self, s: u32) -> Self;
    /// Sum, wrapping at the type.
    fn add(&self, o: &Self) -> Self;
    /// Product, wrapping at the type.
    fn mul(&self, o: &Self) -> Self;
    fn div(&self, o: &Self) -> Self;
    fn rem(&self, o: &Self) -> Self;
    /// Signed quotient of values of `w` bits, truncated toward zero, modulo `2^w`.
    fn divs(&self, o: &Self, w: u32) -> Self;
    /// Signed remainder of values of `w` bits, with the sign of the dividend, modulo `2^w`.
    fn mods(&self, o: &Self, w: u32) -> Self;
    fn ult(&self, o: &Self) -> bool;
    fn slt(&self, o: &Self, w: u32) -> bool;
    fn bit(&self, i: u32) -> bool;
    fn count_ones(&self) -> u64;
    fn trailing_ones(&self) -> u64;
    fn trailing_zeros(&self) -> Option<u64>;
    /// The value if it fits in 32 bits.
    fn small(&self) -> Option<u32>;
}

/// `v` of `w` bits as a signed value; `w` is at most 64.
fn signed64(v: u64, w: u32) -> i128 {
    if w > 0 && v >> (w - 1) & 1 == 1 {
        i128::from(v) - (1i128 << w)
    } else {
        i128::from(v)
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the casts take the low 32 or 64 bits on purpose: results are taken modulo 2^w"
)]
impl Word for u64 {
    fn zero() -> Self {
        0
    }
    fn one() -> Self {
        1
    }
    fn mask(w: u32) -> Self {
        if w >= 64 { u64::MAX } else { (1 << w) - 1 }
    }
    fn of_bits(b: &Bits) -> Self {
        b.words()
            .iter()
            .take(2)
            .enumerate()
            .fold(0, |v, (i, w)| v | u64::from(*w) << (32 * i))
    }
    fn to_bits(&self, w: u32) -> Bits {
        let words = [*self as u32, (*self >> 32) as u32];
        Bits::from_raw(w, words[..(w as usize).div_ceil(32)].to_vec())
    }
    fn and(&self, o: &Self) -> Self {
        self & o
    }
    fn or(&self, o: &Self) -> Self {
        self | o
    }
    fn xor(&self, o: &Self) -> Self {
        self ^ o
    }
    fn shl(&self, s: u32) -> Self {
        self.checked_shl(s).unwrap_or(0)
    }
    fn shr(&self, s: u32) -> Self {
        self.checked_shr(s).unwrap_or(0)
    }
    fn add(&self, o: &Self) -> Self {
        self.wrapping_add(*o)
    }
    fn mul(&self, o: &Self) -> Self {
        self.wrapping_mul(*o)
    }
    fn div(&self, o: &Self) -> Self {
        self / o
    }
    fn rem(&self, o: &Self) -> Self {
        self % o
    }
    fn divs(&self, o: &Self, w: u32) -> Self {
        // In 128 bits the quotient of the most negative value by -1 does not overflow.
        ((signed64(*self, w) / signed64(*o, w)) as u64) & u64::mask(w)
    }
    fn mods(&self, o: &Self, w: u32) -> Self {
        ((signed64(*self, w) % signed64(*o, w)) as u64) & u64::mask(w)
    }
    fn ult(&self, o: &Self) -> bool {
        self < o
    }
    fn slt(&self, o: &Self, w: u32) -> bool {
        signed64(*self, w) < signed64(*o, w)
    }
    fn bit(&self, i: u32) -> bool {
        i < 64 && self >> i & 1 == 1
    }
    fn count_ones(&self) -> u64 {
        u64::from(u64::count_ones(*self))
    }
    fn trailing_ones(&self) -> u64 {
        u64::from(u64::trailing_ones(*self))
    }
    fn trailing_zeros(&self) -> Option<u64> {
        (*self != 0).then(|| u64::from(u64::trailing_zeros(*self)))
    }
    fn small(&self) -> Option<u32> {
        u32::try_from(*self).ok()
    }
}

/// `x` of width `w` as a signed integer.
fn signed_big(x: &BigUint, w: u32) -> BigInt {
    let v = BigInt::from_biguint(Sign::Plus, x.clone());
    if x.bit(u64::from(w - 1)) {
        v - (BigInt::from(1u8) << w)
    } else {
        v
    }
}

/// `x` modulo `2^w`.
fn wrap_big(x: &BigInt, w: u32) -> BigUint {
    let m = BigInt::from(1u8) << w;
    let r = ((x % &m) + &m) % &m;
    r.to_biguint().unwrap_or_default()
}

impl Word for BigUint {
    fn zero() -> Self {
        BigUint::ZERO
    }
    fn one() -> Self {
        BigUint::from(1u8)
    }
    fn mask(w: u32) -> Self {
        (BigUint::from(1u8) << w) - 1u8
    }
    fn of_bits(b: &Bits) -> Self {
        BigUint::from_slice(b.words())
    }
    fn to_bits(&self, w: u32) -> Bits {
        let mut words = self.to_u32_digits();
        words.resize((w as usize).div_ceil(32), 0);
        Bits::from_raw(w, words)
    }
    fn and(&self, o: &Self) -> Self {
        self & o
    }
    fn or(&self, o: &Self) -> Self {
        self | o
    }
    fn xor(&self, o: &Self) -> Self {
        self ^ o
    }
    fn shl(&self, s: u32) -> Self {
        self << s
    }
    fn shr(&self, s: u32) -> Self {
        self >> s
    }
    fn add(&self, o: &Self) -> Self {
        self + o
    }
    fn mul(&self, o: &Self) -> Self {
        self * o
    }
    fn div(&self, o: &Self) -> Self {
        self / o
    }
    fn rem(&self, o: &Self) -> Self {
        self % o
    }
    fn divs(&self, o: &Self, w: u32) -> Self {
        wrap_big(&(signed_big(self, w) / signed_big(o, w)), w)
    }
    fn mods(&self, o: &Self, w: u32) -> Self {
        wrap_big(&(signed_big(self, w) % signed_big(o, w)), w)
    }
    fn ult(&self, o: &Self) -> bool {
        self < o
    }
    fn slt(&self, o: &Self, w: u32) -> bool {
        signed_big(self, w) < signed_big(o, w)
    }
    fn bit(&self, i: u32) -> bool {
        BigUint::bit(self, u64::from(i))
    }
    fn count_ones(&self) -> u64 {
        BigUint::count_ones(self)
    }
    fn trailing_ones(&self) -> u64 {
        BigUint::trailing_ones(self)
    }
    fn trailing_zeros(&self) -> Option<u64> {
        BigUint::trailing_zeros(self)
    }
    fn small(&self) -> Option<u32> {
        u32::try_from(self).ok()
    }
}

/// The internal form of a value: `b` is a subset of `c`, both below `2^width`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct V<W> {
    b: W,
    c: W,
}

impl<W: Word> V<W> {
    fn known(b: W, w: u32) -> Self {
        V { b, c: W::mask(w) }
    }

    fn unknown() -> Self {
        V {
            b: W::zero(),
            c: W::zero(),
        }
    }

    fn of(v: &Val) -> Self {
        let c = W::of_bits(&v.care);
        V {
            b: W::of_bits(&v.bits).and(&c),
            c,
        }
    }

    fn val(&self, w: u32) -> Val {
        Val {
            bits: self.b.to_bits(w),
            care: self.c.to_bits(w),
        }
    }

    fn full(&self, w: u32) -> bool {
        self.c == W::mask(w)
    }
}

/// The bits below the lowest don't-care bit of `c`, within `w`.
fn low<W: Word>(c: &W, w: u32) -> W {
    W::mask(u32::try_from(c.trailing_ones()).unwrap_or(w).min(w))
}

/// `sel ? t : f`, where a don't-care `sel` keeps the bits on which `t` and `f` agree.
fn select<W: Word>(sel: &V<W>, t: &V<W>, f: &V<W>) -> V<W> {
    if sel.c.bit(0) {
        return if sel.b.bit(0) { t.clone() } else { f.clone() };
    }
    let both = t.c.and(&f.c);
    let c = both.xor(&both.and(&t.b.xor(&f.b)));
    V { b: t.b.and(&c), c }
}

/// `and` of the operands: a known 0 decides a bit.
fn and_v<W: Word>(a: &[&V<W>], w: u32) -> V<W> {
    let all = a.iter().fold(W::mask(w), |c, x| c.and(&x.c));
    let zero = a.iter().fold(W::zero(), |z, x| z.or(&x.c.xor(&x.b)));
    let c = all.or(&zero);
    let b = a.iter().fold(W::mask(w), |s, x| s.and(&x.b)).and(&c);
    V { b, c }
}

/// `or` of the operands: a known 1 decides a bit.
fn or_v<W: Word>(a: &[&V<W>], w: u32) -> V<W> {
    let all = a.iter().fold(W::mask(w), |c, x| c.and(&x.c));
    let one = a.iter().fold(W::zero(), |s, x| s.or(&x.b));
    V {
        b: one.clone(),
        c: all.or(&one),
    }
}

/// `x` of `wa` bits extended to `w` bits. A zero extension cares about the new bits; a sign
/// extension cares about them when it cares about the sign bit.
fn ext_v<W: Word>(x: &V<W>, wa: u32, w: u32, ext: crate::op::Ext) -> V<W> {
    if wa >= w {
        return x.clone();
    }
    let hi = W::mask(w).xor(&W::mask(wa));
    if ext == crate::op::Ext::Sext {
        if !x.c.bit(wa - 1) {
            return x.clone();
        }
        let b = if x.b.bit(wa - 1) {
            x.b.or(&hi)
        } else {
            x.b.clone()
        };
        return V { b, c: x.c.or(&hi) };
    }
    V {
        b: x.b.clone(),
        c: x.c.or(&hi),
    }
}

/// A `macc`: the sum of its terms modulo `2^w`. Bit `i` of the result is cared about when, in
/// every term, the bits of the factors up to `i` (less the shift) are: a term has the care
/// prefix of its shortest factor prefix plus its shift.
fn macc_v<W: Word>(terms: &[crate::macc::RawTerm], a: &[&V<W>], wa: &[u32], w: u32) -> V<W> {
    let m = W::mask(w);
    let prefix = |c: &W| u32::try_from(c.trailing_ones()).unwrap_or(w).min(w);
    let mut acc = W::zero();
    let mut known = w;
    let mut at = 0;
    for t in terms {
        let fa = ext_v(a[at], wa[at], w, t.ext);
        let (mut value, mut p) = (fa.b.clone(), prefix(&fa.c));
        at += 1;
        if t.product {
            let fb = ext_v(a[at], wa[at], w, t.ext);
            value = value.mul(&fb.b).and(&m);
            p = p.min(prefix(&fb.c));
            at += 1;
        }
        let shifted = value.shl(t.shift).and(&m);
        known = known.min(p.saturating_add(t.shift).min(w));
        acc = if t.sub {
            acc.add(&shifted.xor(&m)).add(&W::one())
        } else {
            acc.add(&shifted)
        }
        .and(&m);
    }
    let c = W::mask(known);
    V { b: acc.and(&c), c }
}

/// One op of a prepared module, in evaluation order.
#[derive(Clone, Debug)]
struct Node {
    op: OpId,
    kind: OpKind,
    /// The operands, as module-local value indexes.
    args: Vec<u32>,
    /// The operand widths.
    wa: Vec<u32>,
    /// The result, as a module-local value index.
    res: Option<u32>,
    /// The result width, 0 for none.
    w: u32,
    attr: [u32; 2],
    /// The predicate of an `icmp`.
    pred: Option<Pred>,
    /// The value of a `const`.
    konst: Option<Slot>,
    /// Every operand and the result have at most 64 bits.
    small: bool,
    /// The terms of a `macc`, empty for any other op.
    terms: Vec<crate::macc::RawTerm>,
}

/// A value as stored: `u64` for at most 64 bits, `BigUint` above.
#[derive(Clone, Debug)]
enum Slot {
    S(V<u64>),
    B(V<BigUint>),
}

impl Slot {
    fn of(v: V<BigUint>, w: u32) -> Slot {
        if w <= 64 {
            Slot::S(V {
                b: u64::of_bits(&v.b.to_bits(w)),
                c: u64::of_bits(&v.c.to_bits(w)),
            })
        } else {
            Slot::B(v)
        }
    }

    fn known(bits: &Bits) -> Slot {
        let w = bits.width();
        if w <= 64 {
            Slot::S(V::known(u64::of_bits(bits), w))
        } else {
            Slot::B(V::known(BigUint::of_bits(bits), w))
        }
    }

    fn big(&self) -> V<BigUint> {
        match self {
            Slot::S(v) => V {
                b: BigUint::from(v.b),
                c: BigUint::from(v.c),
            },
            Slot::B(v) => v.clone(),
        }
    }

    fn val(&self, w: u32) -> Val {
        match self {
            Slot::S(v) => v.val(w),
            Slot::B(v) => v.val(w),
        }
    }
}

/// Evaluates one op whose operands are known.
#[allow(
    clippy::too_many_lines,
    reason = "one match arm per op kind reads best in one place"
)]
fn step<W: Word>(n: &Node, a: &[&V<W>]) -> V<W> {
    let w = n.w;
    let wa = &n.wa;
    let m = W::mask(w);
    match n.kind {
        OpKind::Undef => V::unknown(),
        // The same bits and care: a don't-care bit is one fixed value for every use of the
        // result, which the care mask cannot say (it holds no relation between two uses), so the
        // bit stays don't-care. A care bit of 0 makes no claim, and is sound.
        OpKind::Freeze | OpKind::Bitcast => a[0].clone(),
        // Element 0 is in the lowest bits.
        OpKind::ArrayCreate => pack(a.iter().map(|x| (&x.b, &x.c)), wa[0], w),
        // An index that is not fully cared about, or of at least the number of elements,
        // gives a don't-care element.
        OpKind::ArrayGet | OpKind::ReadPort => match a[1].b.small().filter(|_| a[1].full(wa[1])) {
            Some(i) if i < wa[0] / w => {
                let at = i * w;
                V {
                    b: a[0].b.shr(at).and(&m),
                    c: a[0].c.shr(at).and(&m),
                }
            }
            _ => V::unknown(),
        },
        OpKind::ArrayInject => array_inject(a, wa, w),
        // The bits at and above the start of the operand; a bit past its top has no care, and a
        // start that is not fully cared about or too large for a shift gives no care at all.
        OpKind::Shiftx => match a[1].b.small().filter(|_| a[1].full(wa[1])) {
            Some(s) => V {
                b: a[0].b.shr(s).and(&m),
                c: a[0].c.shr(s).and(&m),
            },
            None => V::unknown(),
        },
        OpKind::Add | OpKind::Sub | OpKind::Neg | OpKind::Mul => {
            // Bit i of the result depends on bits 0 to i of every operand.
            let c = a.iter().fold(m.clone(), |c, x| c.and(&low(&x.c, w)));
            let b = match n.kind {
                OpKind::Add => a.iter().fold(W::zero(), |s, x| s.add(&x.b)),
                // Two's complement: a - b = a + (b ^ m) + 1.
                OpKind::Sub => a[0].b.add(&a[1].b.xor(&m)).add(&W::one()),
                OpKind::Neg => a[0].b.xor(&m).add(&W::one()),
                _ => a[0].b.mul(&a[1].b),
            };
            V {
                b: b.and(&m).and(&c),
                c,
            }
        }
        OpKind::Macc => macc_v(&n.terms, a, wa, w),
        OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS => {
            if !a[0].full(w) || !a[1].full(w) || a[1].b == W::zero() {
                return V::unknown();
            }
            let b = match n.kind {
                OpKind::DivU => a[0].b.div(&a[1].b),
                OpKind::ModU => a[0].b.rem(&a[1].b),
                OpKind::DivS => a[0].b.divs(&a[1].b, w),
                _ => a[0].b.mods(&a[1].b, w),
            };
            V::known(b, w)
        }
        OpKind::And => and_v(a, w),
        OpKind::Or => or_v(a, w),
        OpKind::Xor => {
            let c = a.iter().fold(m.clone(), |c, x| c.and(&x.c));
            let b = a.iter().fold(W::zero(), |s, x| s.xor(&x.b)).and(&c);
            V { b, c }
        }
        OpKind::Not => V {
            b: a[0].c.xor(&a[0].b),
            c: a[0].c.clone(),
        },
        OpKind::AndR => {
            if a[0].c != a[0].b {
                V::known(W::zero(), 1)
            } else if a[0].full(wa[0]) {
                V::known(W::one(), 1)
            } else {
                V::unknown()
            }
        }
        OpKind::OrR => {
            if a[0].b != W::zero() {
                V::known(W::one(), 1)
            } else if a[0].full(wa[0]) {
                V::known(W::zero(), 1)
            } else {
                V::unknown()
            }
        }
        OpKind::XorR => {
            if a[0].full(wa[0]) {
                let odd = a[0].b.count_ones() % 2 == 1;
                V::known(if odd { W::one() } else { W::zero() }, 1)
            } else {
                V::unknown()
            }
        }
        OpKind::Icmp => match n.pred {
            Some(p) => icmp(p, a[0], a[1], wa[0]),
            None => unreachable!("an icmp is prepared with its predicate"),
        },
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => shift(n.kind, a[0], a[1], w),
        OpKind::Extract => {
            let low = n.attr[0];
            V {
                b: a[0].b.shr(low).and(&m),
                c: a[0].c.shr(low).and(&m),
            }
        }
        OpKind::Concat => {
            let mut out = V::<W>::unknown();
            for (x, xw) in a.iter().zip(wa) {
                out.b = out.b.shl(*xw).or(&x.b);
                out.c = out.c.shl(*xw).or(&x.c);
            }
            out
        }
        OpKind::Replicate => {
            let mut out = V::<W>::unknown();
            for _ in 0..n.attr[0] {
                out.b = out.b.shl(wa[0]).or(&a[0].b);
                out.c = out.c.shl(wa[0]).or(&a[0].c);
            }
            out
        }
        OpKind::Zext => V {
            b: a[0].b.clone(),
            c: a[0].c.or(&m.xor(&W::mask(wa[0]))),
        },
        OpKind::Sext => {
            let top = m.xor(&W::mask(wa[0]));
            let sign = wa[0] - 1;
            let fill = |x: &W| if x.bit(sign) { x.or(&top) } else { x.clone() };
            V {
                b: fill(&a[0].b),
                c: fill(&a[0].c),
            }
        }
        OpKind::Mux => select(a[0], a[1], a[2]),
        OpKind::OnehotMux => {
            // With a don't-care select bit, some choice of it is not one-hot.
            if a[0].full(wa[0]) && a[0].b.count_ones() == 1 {
                a[0].b
                    .trailing_zeros()
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| a.get(i + 1))
                    .map_or_else(V::unknown, |d| (*d).clone())
            } else {
                V::unknown()
            }
        }
        OpKind::Tristate => {
            if a[0].c.bit(0) && a[0].b.bit(0) {
                a[1].clone()
            } else {
                V::unknown()
            }
        }
        OpKind::Const
        | OpKind::Input
        | OpKind::Output
        | OpKind::Reg
        | OpKind::Latch
        | OpKind::ClockGate
        | OpKind::Memory
        | OpKind::WritePort
        | OpKind::Inst => unreachable!("{} is not evaluated by step", n.kind.name()),
    }
}

/// The array of `total` bits whose elements of `ew` bits are the given (bits, care) pairs, element
/// 0 first. It writes each element into the words of the result once, so the work is
/// proportional to the bits and not to the bits times the number of elements.
fn pack<'a, W: Word + 'a>(
    parts: impl Iterator<Item = (&'a W, &'a W)>,
    ew: u32,
    total: u32,
) -> V<W> {
    let words = (total as usize).div_ceil(32);
    let (mut b, mut c) = (vec![0u32; words], vec![0u32; words]);
    for (k, (pb, pc)) in parts.enumerate() {
        let at = k * ew as usize;
        for (dst, src) in [(&mut b, pb.to_bits(ew)), (&mut c, pc.to_bits(ew))] {
            for (j, word) in src.words().iter().enumerate() {
                let pos = at + 32 * j;
                let (i, off) = (pos / 32, pos % 32);
                dst[i] |= word << off;
                if off != 0 && i + 1 < words {
                    dst[i + 1] |= word >> (32 - off);
                }
            }
        }
    }
    let make = |w: Vec<u32>| {
        W::of_bits(&Bits::from_words(total, &w).unwrap_or_else(|_| Bits::zero(total)))
    };
    V {
        b: make(b),
        c: make(c),
    }
}

/// `array_inject(a, i, v)` on an array of `total` bits with elements of `wa[2]` bits: the array
/// with element `i` set to `v`. An index of at least the number of elements changes nothing. An
/// index that is not fully cared about may be any element, so each bit of the result is cared
/// about where the array and `v` are, and agree.
fn array_inject<W: Word>(a: &[&V<W>], wa: &[u32], total: u32) -> V<W> {
    let (ew, len) = (wa[2], total / wa[2]);
    let known = a[1].full(wa[1]);
    if known {
        return match a[1].b.small() {
            Some(i) if i < len => {
                let at = i * ew;
                let hole = W::mask(total).xor(&W::mask(ew).shl(at));
                V {
                    b: a[0].b.and(&hole).or(&a[2].b.shl(at)),
                    c: a[0].c.and(&hole).or(&a[2].c.shl(at)),
                }
            }
            _ => a[0].clone(),
        };
    }
    let V { b: vb, c: vc } = pack((0..len).map(|_| (&a[2].b, &a[2].c)), ew, total);
    let both = a[0].c.and(&vc);
    let c = both.xor(&both.and(&a[0].b.xor(&vb)));
    V {
        b: a[0].b.and(&c),
        c,
    }
}

/// `icmp` with predicate `p` on operands of width `w`.
fn icmp<W: Word>(p: Pred, x: &V<W>, y: &V<W>, w: u32) -> V<W> {
    let bool_v = |r: bool| V::known(if r { W::one() } else { W::zero() }, 1);
    let known = x.full(w) && y.full(w);
    if matches!(p, Pred::Eq | Pred::Ne) {
        // One bit that both know and that differs decides it.
        let differs = x.b.xor(&y.b).and(&x.c).and(&y.c) != W::zero();
        if !differs && !known {
            return V::unknown();
        }
        return bool_v(differs == (p == Pred::Ne));
    }
    if !known {
        return V::unknown();
    }
    let (a, b) = (&x.b, &y.b);
    bool_v(match p {
        Pred::Ult => a.ult(b),
        Pred::Ule => !b.ult(a),
        Pred::Ugt => b.ult(a),
        Pred::Uge => !a.ult(b),
        Pred::Slt => a.slt(b, w),
        Pred::Sle => !b.slt(a, w),
        Pred::Sgt => b.slt(a, w),
        Pred::Sge => !a.slt(b, w),
        Pred::Eq | Pred::Ne => unreachable!("decided above"),
    })
}

/// `shl`, `shru` or `shrs` of `x` by `by`, width `w`.
fn shift<W: Word>(kind: OpKind, x: &V<W>, by: &V<W>, w: u32) -> V<W> {
    let m = W::mask(w);
    if !by.full(w) {
        return V::unknown();
    }
    // The fill of `shrs`: copies of the sign bit and of its care bit.
    let (sign_b, sign_c) = if kind == OpKind::ShrS {
        (x.b.bit(w - 1), x.c.bit(w - 1))
    } else {
        (false, true)
    };
    let s = match by.b.small() {
        Some(s) if s < w => s,
        _ => {
            let fill = |on: bool| if on { m.clone() } else { W::zero() };
            return V {
                b: fill(sign_b),
                c: fill(sign_c),
            };
        }
    };
    if kind == OpKind::Shl {
        return V {
            b: x.b.shl(s).and(&m),
            c: x.c.shl(s).or(&W::mask(s)).and(&m),
        };
    }
    let top = m.xor(&W::mask(w - s));
    let fill = |on: bool| if on { top.clone() } else { W::zero() };
    V {
        b: x.b.shr(s).or(&fill(sign_b)),
        c: x.c.shr(s).or(&fill(sign_c)),
    }
}

/// The kinds whose results the caller gives, or that the evaluator does not run: ports, state
/// (a `memory` gives its contents; a `write_port` has no result and acts in [`memory_next`])
/// and instances.
fn is_source(kind: OpKind) -> bool {
    matches!(
        kind,
        OpKind::Input
            | OpKind::Output
            | OpKind::Memory
            | OpKind::WritePort
            | OpKind::Reg
            | OpKind::Latch
            | OpKind::ClockGate
            | OpKind::Inst
    )
}

/// A module prepared for evaluation: its values indexed locally and its ops in a
/// topological order, built once and run on many patterns.
///
/// It takes a module that passes [`crate::verify()`]; on a module that does not (wrong
/// operand counts or widths), evaluation may panic.
#[derive(Debug)]
pub struct Evaluator<'a> {
    ir: &'a WordIr,
    m: WModuleId,
    /// The values of the module, ascending.
    values: Vec<ValueId>,
    /// The width of each value.
    widths: Vec<u32>,
    /// Whether each value is a source: an input or a result of state or an instance.
    source: Vec<bool>,
    /// The ops to evaluate, in order. A `clock_gate` is a node with no evaluation, so that
    /// its clock path orders the ops as in the verifier.
    nodes: Vec<Node>,
}

impl<'a> Evaluator<'a> {
    /// Prepares module `m` of `ir`.
    ///
    /// # Errors
    /// `WRD0104` when ops of the module form a combinational cycle; the clock path of a
    /// `clock_gate` counts, its enables do not. `WRD0103` when an operand is not a value of
    /// the module, `WRD0109` for an `icmp` with an unknown predicate; the verifier reports
    /// both first.
    pub fn new(ir: &'a WordIr, m: WModuleId) -> Result<Evaluator<'a>, Diagnostic> {
        let ops = ir.ops_of(m);
        let mut values = Vec::new();
        let mut source = Vec::new();
        for op in &ops {
            let src = is_source(ir.op_kind(*op));
            for v in ir.op_results(*op) {
                values.push(ValueId::new(v));
                source.push(src);
            }
        }
        let widths = values.iter().map(|v| ir.value_width(*v)).collect();
        let index = |v: ValueId| {
            values
                .binary_search(&v)
                .ok()
                .and_then(|i| u32::try_from(i).ok())
        };
        let kept: Vec<OpId> = ops
            .into_iter()
            .filter(|o| {
                let k = ir.op_kind(*o);
                !is_source(k)
                    || k == OpKind::ClockGate
                    || (k == OpKind::Output && ir.op_results(*o).is_empty())
            })
            .collect();
        let order = order(ir, &kept)?;
        let mut nodes = Vec::with_capacity(order.len());
        for op in order {
            nodes.push(node(ir, m, op, &index)?);
        }
        Ok(Evaluator {
            ir,
            m,
            values,
            widths,
            source,
            nodes,
        })
    }

    /// Evaluates the module on the free values `free`.
    ///
    /// `free` gives the value of every source that the evaluation reads: the module inputs
    /// and the results of `reg`, `latch`, `clock_gate` and `inst` ops (and the outputs of a
    /// library module), all with every bit cared about, in any order. The result holds every
    /// free value and every value computed from them, ascending by `ValueId`. A source that
    /// no op reads may be left out.
    ///
    /// # Errors
    /// `WRD0302` when an entry of `free` is not a source value of the module, has another
    /// width than its value, or is given twice. `WRD0301` when an op reads a source that
    /// `free` does not give.
    pub fn eval(&self, free: &[(ValueId, Bits)]) -> Result<Vec<(ValueId, Val)>, Diagnostic> {
        let mut slots: Vec<Option<Slot>> = vec![None; self.values.len()];
        for (v, bits) in free {
            let bad = |why: &str| Diagnostic::new(WRD0302, format!("free value {v} {why}"));
            if v.raw() >= self.ir.value_count() {
                return Err(bad("does not exist"));
            }
            let i = match self.values.binary_search(v) {
                Ok(i) if self.source[i] => i,
                _ => {
                    return Err(bad(&format!(
                        "is not an input, state or instance output of {}",
                        self.ir.module_name(self.m)
                    )));
                }
            };
            if bits.width() != self.widths[i] {
                return Err(bad(&format!(
                    "has {} bits, and the value has {}",
                    bits.width(),
                    self.widths[i]
                )));
            }
            if slots[i].is_some() {
                return Err(bad("is given twice"));
            }
            slots[i] = Some(Slot::known(bits));
        }
        for n in &self.nodes {
            if n.kind == OpKind::ClockGate {
                continue;
            }
            if let Some(i) = n.args.iter().find(|i| slots[**i as usize].is_none()) {
                return Err(self.not_free(n.op, self.values[*i as usize]));
            }
            let Some(r) = n.res else { continue };
            let out = if let Some(k) = &n.konst {
                k.clone()
            } else if n.small {
                let a: Vec<&V<u64>> = n
                    .args
                    .iter()
                    .filter_map(|i| match &slots[*i as usize] {
                        Some(Slot::S(v)) => Some(v),
                        _ => None,
                    })
                    .collect();
                Slot::S(step(n, &a))
            } else {
                let big: Vec<V<BigUint>> = n
                    .args
                    .iter()
                    .filter_map(|i| slots[*i as usize].as_ref().map(Slot::big))
                    .collect();
                let a: Vec<&V<BigUint>> = big.iter().collect();
                Slot::of(step(n, &a), n.w)
            };
            slots[r as usize] = Some(out);
        }
        Ok(slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((self.values[i], s.as_ref()?.val(self.widths[i]))))
            .collect())
    }

    /// The same evaluator with every op on the `BigUint` path, for the differential test of
    /// the two paths.
    #[cfg(test)]
    pub(crate) fn without_u64(mut self) -> Evaluator<'a> {
        for n in &mut self.nodes {
            n.small = false;
        }
        self
    }

    fn not_free(&self, op: OpId, v: ValueId) -> Diagnostic {
        let ir = self.ir;
        Diagnostic::new(
            WRD0301,
            format!(
                "{op} ({}) of {} reads {v}, the result of {} ({}), which is not a free value",
                ir.op_kind(op).name(),
                ir.module_name(self.m),
                ir.value_op(v),
                ir.op_kind(ir.value_op(v)).name(),
            ),
        )
    }
}

/// The node of `op`, with operands as local indexes.
fn node(
    ir: &WordIr,
    m: WModuleId,
    op: OpId,
    index: &impl Fn(ValueId) -> Option<u32>,
) -> Result<Node, Diagnostic> {
    let kind = ir.op_kind(op);
    let argv = ir.op_args(op);
    let mut args = Vec::with_capacity(argv.len());
    for v in &argv {
        args.push(index(*v).ok_or_else(|| {
            Diagnostic::new(
                WRD0103,
                format!(
                    "{op} reads {v}, which is not a value of {}",
                    ir.module_name(m)
                ),
            )
        })?);
    }
    let wa: Vec<u32> = argv.iter().map(|v| ir.value_width(*v)).collect();
    let rs = ir.op_results(op);
    let (res, w) = if rs.is_empty() {
        (None, 0)
    } else {
        let v = ValueId::new(rs.start);
        (index(v), ir.value_width(v))
    };
    let attr = ir.op_attr(op);
    let pred = if kind == OpKind::Icmp {
        Some(Pred::from_code(attr[0]).ok_or_else(|| {
            Diagnostic::new(
                WRD0109,
                format!("{op} has the unknown icmp predicate {}", attr[0]),
            )
        })?)
    } else {
        None
    };
    let konst = (kind == OpKind::Const).then(|| Slot::known(&ir.const_bits(op)));
    let small = w <= 64 && wa.iter().all(|x| *x <= 64);
    let terms = if kind == OpKind::Macc {
        ir.macc_checked(op)
            .map_err(|why| Diagnostic::new(WRD0102, why))?
    } else {
        Vec::new()
    };
    Ok(Node {
        op,
        kind,
        args,
        wa,
        res,
        w,
        attr,
        pred,
        konst,
        small,
        terms,
    })
}

/// The operands of `op` that order it: the clock alone for a `clock_gate`, whose latch cuts
/// the enables.
fn deps(ir: &WordIr, op: OpId) -> Vec<ValueId> {
    let mut a = ir.op_args(op);
    if ir.op_kind(op) == OpKind::ClockGate {
        a.truncate(1);
    }
    a
}

/// `ops` (ascending) in Kahn's order, the lowest op ID first among the ready ones [Kahn 1962].
fn order(ir: &WordIr, ops: &[OpId]) -> Result<Vec<OpId>, Diagnostic> {
    let index = |o: OpId| ops.binary_search(&o).ok();
    let mut waiting = vec![0usize; ops.len()];
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); ops.len()];
    let mut ready = BTreeSet::new();
    for (i, op) in ops.iter().enumerate() {
        let producers: BTreeSet<usize> = deps(ir, *op)
            .iter()
            .filter_map(|a| index(ir.value_op(*a)))
            .collect();
        waiting[i] = producers.len();
        for p in producers {
            readers[p].push(i);
        }
        if waiting[i] == 0 {
            ready.insert(i);
        }
    }
    let mut out = Vec::with_capacity(ops.len());
    let mut done = vec![false; ops.len()];
    while let Some(i) = ready.pop_first() {
        done[i] = true;
        out.push(ops[i]);
        for r in std::mem::take(&mut readers[i]) {
            waiting[r] -= 1;
            if waiting[r] == 0 {
                ready.insert(r);
            }
        }
    }
    match done.iter().position(|d| !d) {
        Some(start) => Err(cycle(ir, ops, &done, start)),
        None => Ok(out),
    }
}

/// `WRD0104` for one cycle among the ops left over: each has an operand made by another one
/// left over, so following those operands from `start` closes a loop.
fn cycle(ir: &WordIr, ops: &[OpId], done: &[bool], start: usize) -> Diagnostic {
    let left = |o: OpId| ops.binary_search(&o).ok().filter(|i| !done[*i]);
    let mut path = vec![start];
    let mut seen = vec![usize::MAX; ops.len()];
    seen[start] = 0;
    let mut at = start;
    let first = loop {
        let next = deps(ir, ops[at])
            .iter()
            .find_map(|a| left(ir.value_op(*a)))
            .unwrap_or(start);
        if seen[next] != usize::MAX {
            break seen[next];
        }
        seen[next] = path.len();
        path.push(next);
        at = next;
    };
    let mut on: Vec<OpId> = path[first..].iter().map(|i| ops[*i]).collect();
    on.sort();
    let list: Vec<String> = on.iter().map(ToString::to_string).collect();
    Diagnostic::new(
        WRD0104,
        format!(
            "combinational cycle in {} through {}",
            ir.module_name(ir.op_module(ops[start])),
            list.join(", ")
        ),
    )
}

/// Evaluates the combinational ops of module `m` once: [`Evaluator::new`], then
/// [`Evaluator::eval`]. Prepare an [`Evaluator`] to run many patterns.
///
/// It takes a module that passes [`crate::verify()`].
///
/// # Errors
/// The errors of [`Evaluator::new`] and [`Evaluator::eval`].
pub fn eval_comb(
    ir: &WordIr,
    m: WModuleId,
    free: &[(ValueId, Bits)],
) -> Result<Vec<(ValueId, Val)>, Diagnostic> {
    Evaluator::new(ir, m)?.eval(free)
}

/// Reads the values of one op from `vals`, sorted by `ValueId` as [`Evaluator::eval`]
/// returns them, for a next-state helper. Only the values that the helper reads must be
/// there.
struct Reader<'v> {
    op: OpId,
    kind: OpKind,
    helper: &'static str,
    args: Vec<ValueId>,
    out: ValueId,
    vals: &'v [(ValueId, Val)],
}

impl<'v> Reader<'v> {
    /// The reader of `op`, after checking that it is a `want`.
    fn new(
        ir: &WordIr,
        op: OpId,
        want: OpKind,
        helper: &'static str,
        vals: &'v [(ValueId, Val)],
    ) -> Result<Reader<'v>, Diagnostic> {
        let kind = ir.op_kind(op);
        if kind != want {
            return Err(Diagnostic::new(
                WRD0303,
                format!(
                    "{helper} needs a {}, and {op} is a {}",
                    want.name(),
                    kind.name()
                ),
            ));
        }
        Ok(Reader {
            op,
            kind,
            helper,
            args: ir.op_args(op),
            out: ValueId::new(ir.op_results(op).start),
            vals,
        })
    }

    fn get(&self, v: ValueId) -> Result<V<BigUint>, Diagnostic> {
        self.vals
            .binary_search_by_key(&v, |(k, _)| *k)
            .map(|i| V::of(&self.vals[i].1))
            .map_err(|_| {
                Diagnostic::new(
                    WRD0301,
                    format!(
                        "{} of {} ({}) reads {v}, which the values do not give",
                        self.helper,
                        self.op,
                        self.kind.name()
                    ),
                )
            })
    }

    /// Operand `i`.
    fn arg(&self, i: usize) -> Result<V<BigUint>, Diagnostic> {
        self.get(self.args[i])
    }

    /// The present value of the result.
    fn present(&self) -> Result<V<BigUint>, Diagnostic> {
        self.get(self.out)
    }
}

fn result_width(ir: &WordIr, op: OpId) -> u32 {
    ir.value_width(ValueId::new(ir.op_results(op).start))
}

/// The value a `reg` takes at the next rising clock edge.
///
/// `vals` holds the values that the formula reads, sorted by `ValueId` as
/// [`Evaluator::eval`] returns them: `d`; the enable and the present value of the register
/// when it has an enable; the reset and the reset value when it has a reset. The clock is not
/// read. The register takes the reset value while the reset (sync or async) is 1, else keeps
/// its value while the enable is 0, else takes `d`; a reset under the enable (`rst sync_en`)
/// acts only while the enable is 1. A don't-care enable or reset keeps the bits on which both
/// choices agree.
///
/// # Errors
/// `WRD0303` when `op` is not a `reg`, `WRD0301` when `vals` lacks a value that the formula
/// reads.
pub fn reg_next(ir: &WordIr, op: OpId, vals: &[(ValueId, Val)]) -> Result<Val, Diagnostic> {
    let r = Reader::new(ir, op, OpKind::Reg, "reg_next", vals)?;
    let flags = ir.op_attr(op)[0];
    let mut next = r.arg(1)?;
    if flags & 8 != 0 {
        // The reset under the enable: `en ? (r ? rv : d) : state`.
        let loaded = select(&r.arg(3)?, &r.arg(4)?, &next);
        return Ok(select(&r.arg(2)?, &loaded, &r.present()?).val(result_width(ir, op)));
    }
    let mut i = 2;
    if flags & 1 != 0 {
        next = select(&r.arg(i)?, &next, &r.present()?);
        i += 1;
    }
    if flags & 2 != 0 {
        next = select(&r.arg(i)?, &r.arg(i + 1)?, &next);
    }
    Ok(next.val(result_width(ir, op)))
}

/// The value of a `latch`: `d` while the enable is 1, else its present value.
///
/// `vals` holds the enable, `d` and the present value of the latch, sorted by `ValueId`. A
/// don't-care enable keeps the bits on which both choices agree.
///
/// # Errors
/// `WRD0303` when `op` is not a `latch`, `WRD0301` when `vals` lacks one of the values.
pub fn latch_next(ir: &WordIr, op: OpId, vals: &[(ValueId, Val)]) -> Result<Val, Diagnostic> {
    let r = Reader::new(ir, op, OpKind::Latch, "latch_next", vals)?;
    Ok(select(&r.arg(0)?, &r.arg(1)?, &r.present()?).val(result_width(ir, op)))
}

/// The state and output of a `clock_gate`, from [`clock_gate_next`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateNext {
    /// The value of the enable latch.
    pub latched: Val,
    /// The gated clock: `clk & latched`.
    pub out: Val,
}

/// The enable latch and the output of a `clock_gate` (`clk & latch(en | te)`, the latch
/// transparent while `clk` is 0).
///
/// `vals` holds `clk`, `en` and `te`, sorted by `ValueId`; `latched` is the value the
/// enable latch holds. While `clk` is 0 the latch takes `en | te`; while it is 1 it keeps
/// `latched`. The output is `clk & latch`; the caller gives it back as the free value of the
/// `clock_gate` result.
///
/// # Errors
/// `WRD0303` when `op` is not a `clock_gate`, `WRD0301` when `vals` lacks one of the values.
pub fn clock_gate_next(
    ir: &WordIr,
    op: OpId,
    vals: &[(ValueId, Val)],
    latched: &Val,
) -> Result<GateNext, Diagnostic> {
    let r = Reader::new(ir, op, OpKind::ClockGate, "clock_gate_next", vals)?;
    let (clk, en, te) = (r.arg(0)?, r.arg(1)?, r.arg(2)?);
    let held = V::of(latched);
    let enable = or_v(&[&en, &te], 1);
    let l = select(&clk, &held, &enable);
    let out = and_v(&[&clk, &l], 1);
    Ok(GateNext {
        latched: l.val(1),
        out: out.val(1),
    })
}

/// The memories of module `m` with their write ports, in the order of the ops: each entry is
/// the `memory` op and its `write_port` ops in priority order (the later port wins), one pass
/// over the ops of the module. A memory with no port has an empty list.
#[must_use]
pub fn write_ports(ir: &WordIr, m: WModuleId) -> Vec<(OpId, Vec<OpId>)> {
    ir.memory_ports(m)
}

/// The 32 bits of `words` from bit `pos` on, 0 past the end.
fn window(words: &[u32], pos: usize) -> u32 {
    let (i, off) = (pos / 32, pos % 32);
    let lo = words.get(i).copied().unwrap_or(0) >> off;
    if off == 0 {
        lo
    } else {
        lo | words.get(i + 1).copied().unwrap_or(0) << (32 - off)
    }
}

/// The contents that a `memory` holds after the next rising clock edge.
///
/// `ports` are its `write_port` ops in priority order ([`write_ports`]); `vals` holds the
/// present contents of the memory and the operands of every port, sorted by `ValueId` as
/// [`Evaluator::eval`] returns them. The ports apply one after the other, so the later port
/// wins where two write the same bit. A port writes the bits of row `addr` that its mask has
/// at 1 when its enable is 1, and nothing when `addr` is not below the number of rows. A
/// don't-care enable, mask bit or address keeps the bits on which a write and no write agree
/// (an address that is not fully cared about may reach any row). A port on a known row costs
/// the width of a row, one on an unknown address the contents; the rows are cut and put
/// together once.
///
/// # Errors
/// `WRD0303` when `mem` is not a `memory` or a port is not a `write_port`, `WRD0301` when `vals`
/// lacks a value that the formula reads.
pub fn memory_next(
    ir: &WordIr,
    mem: OpId,
    ports: &[OpId],
    vals: &[(ValueId, Val)],
) -> Result<Val, Diagnostic> {
    let m = Reader::new(ir, mem, OpKind::Memory, "memory_next", vals)?;
    let present = &vals
        .binary_search_by_key(&m.out, |(k, _)| *k)
        .map_err(|_| {
            Diagnostic::new(
                WRD0301,
                format!(
                    "memory_next of {mem} reads {}, which the values do not give",
                    m.out
                ),
            )
        })
        .map(|i| &vals[i].1)?;
    let total = result_width(ir, mem);
    let ty = ir.value_ty(m.out);
    let crate::ty::Ty::Array { len: rows, elem: w } = ty else {
        return Err(Diagnostic::new(
            WRD0303,
            format!("memory_next needs a memory of rows, and {mem} has the type {ty}"),
        ));
    };
    // The contents as words of bits and of care; a port changes the rows it reaches in place,
    // so a call costs the words of the contents once and a row for each port on a known row.
    let words = (total as usize).div_ceil(32);
    let mut sb: Vec<u32> = (0..words).map(|i| present.bits.words()[i]).collect();
    let mut sc: Vec<u32> = (0..words).map(|i| present.care.words()[i]).collect();
    for (b, c) in sb.iter_mut().zip(&sc) {
        *b &= *c;
    }
    let full = BigUint::mask(w);
    let mut ordered = ports.to_vec();
    ordered.sort_by_key(|p| (ir.op_attr(*p)[0], p.raw()));
    for p in &ordered {
        let r = Reader::new(ir, *p, OpKind::WritePort, "memory_next", vals)?;
        let (addr, en, data, mask) = (r.arg(2)?, r.arg(3)?, r.arg(4)?, r.arg(5)?);
        let wa = ir.value_width(r.args[2]);
        let en1 = en.c.bit(0) && en.b.bit(0);
        let en0 = en.c.bit(0) && !en.b.bit(0);
        let mk1 = mask.c.and(&mask.b);
        let mk0 = mask.c.xor(&mask.b.and(&mask.c));
        let d = if en1 { mk1 } else { BigUint::ZERO };
        let n = if en0 { full.clone() } else { mk0 };
        let maybe = full.xor(&d.or(&n));
        let apply =
            |at: u32, wd: &BigUint, nw: &BigUint, mb: &BigUint, sb: &mut [u32], sc: &mut [u32]| {
                let ob = BigUint::of_bits(&bit_words(sb, at, w));
                let oc = BigUint::of_bits(&bit_words(sc, at, w));
                let both = oc.and(&data.c).and(&ob.xor(&data.b).xor(&full)).and(mb);
                let c = wd.and(&data.c).or(&oc.and(nw)).or(&both);
                let b = wd.and(&data.b).or(&ob.and(nw)).or(&ob.and(mb)).and(&c);
                put_words(sb, at, &b.to_bits(w));
                put_words(sc, at, &c.to_bits(w));
            };
        if addr.full(wa) {
            if let Some(i) = addr.b.small().filter(|i| *i < rows) {
                apply(i * w, &d, &n, &maybe, &mut sb, &mut sc);
            }
        } else {
            let any = full.xor(&n);
            for i in 0..rows {
                apply(i * w, &BigUint::ZERO, &n, &any, &mut sb, &mut sc);
            }
        }
    }
    Ok(Val {
        bits: Bits::from_raw(total, sb),
        care: Bits::from_raw(total, sc),
    })
}

/// Bits `at .. at + w` of `words` as bits of width `w`.
fn bit_words(words: &[u32], at: u32, w: u32) -> Bits {
    let out: Vec<u32> = (0..w.div_ceil(32))
        .map(|j| {
            let x = window(words, at as usize + 32 * j as usize);
            let rest = w - 32 * j;
            if rest >= 32 {
                x
            } else {
                x & ((1u32 << rest) - 1)
            }
        })
        .collect();
    Bits::from_raw(w, out)
}

/// Writes the bits of `row` at bit `at` of `words`.
fn put_words(words: &mut [u32], at: u32, row: &Bits) {
    for k in 0..row.width() {
        let pos = (at + k) as usize;
        let (i, off) = (pos / 32, pos % 32);
        if row.bit(k) {
            words[i] |= 1 << off;
        } else {
            words[i] &= !(1 << off);
        }
    }
}
