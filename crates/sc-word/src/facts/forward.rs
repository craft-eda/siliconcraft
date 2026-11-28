//! The forward rules: known bits and the unsigned interval of a result from those of its
//! operands.
//!
//! Every rule is derived from the table of `formats/word-text.md`, not from a compiler's
//! `KnownBits`: a division by zero and a `onehot_mux` whose select is not one-hot are free
//! values, so a fact about them holds only where the rule can exclude that case; a shift by the
//! width or more gives 0 (or the sign fill). A fact holds for every choice of the free values
//! of the operands, because each operand fact does.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::similar_names,
    clippy::needless_range_loop,
    clippy::match_same_arms,
    reason = "a, b are operands, w a width, m a mutation; one match arm for each op kind; casts take a bit index or a value that a width bounds; lo and hi, alo and blo are the ends of two intervals"
)]

use crate::bits::Bits;
use crate::facts::limbs as l;
use crate::facts::rules::FactRule as R;
use crate::op::{OpKind, Pred};

/// The largest value of `w <= 64` bits.
#[must_use]
pub fn wmax(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }
}

/// What is known about one value: the bits that are 0 or 1 for every choice of the free values
/// and, for a value of at most 64 bits, an interval `lo..=hi` of its unsigned value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fv {
    /// The width.
    pub w: u32,
    /// The bits known to be 0.
    pub zero: Vec<u64>,
    /// The bits known to be 1.
    pub one: Vec<u64>,
    /// The least unsigned value (0 above 64 bits).
    pub lo: u64,
    /// The greatest unsigned value (`u64::MAX` above 64 bits).
    pub hi: u64,
}

impl Fv {
    /// Nothing is known of a value of `w` bits.
    #[must_use]
    pub fn full(w: u32) -> Fv {
        Fv {
            w,
            zero: l::zeros(w),
            one: l::zeros(w),
            lo: 0,
            hi: if w <= 64 { wmax(w) } else { u64::MAX },
        }
    }

    /// The constant `b`.
    #[must_use]
    pub fn konst(b: &Bits) -> Fv {
        let w = b.width();
        let mut one = l::zeros(w);
        for (i, x) in b.words().iter().enumerate() {
            one[i / 2] |= u64::from(*x) << (32 * (i % 2));
        }
        let zero = l::not(&one, w);
        let mut f = Fv {
            w,
            zero,
            one,
            lo: 0,
            hi: 0,
        };
        f.lo = if w <= 64 { f.one[0] } else { 0 };
        f.hi = if w <= 64 { f.one[0] } else { u64::MAX };
        f
    }

    /// Whether every bit is known.
    #[must_use]
    pub fn is_known(&self) -> bool {
        l::popcount(&self.zero) + l::popcount(&self.one) == self.w
    }

    /// The value, when every bit is known.
    #[must_use]
    pub fn value(&self) -> Option<Bits> {
        self.is_known().then(|| self.known_ones()).flatten()
    }

    /// The bits known to be 1 as a constant (the other bits are 0).
    #[must_use]
    pub fn known_ones(&self) -> Option<Bits> {
        let words: Vec<u32> = (0..(self.w as usize).div_ceil(32))
            .map(|i| (self.one[i / 2] >> (32 * (i % 2))) as u32)
            .collect();
        Bits::from_words(self.w, &words).ok()
    }

    /// The low limb of the value when every bit is known and it fits in 64 bits.
    #[must_use]
    pub fn small_value(&self) -> Option<u64> {
        (self.is_known() && self.one.iter().skip(1).all(|x| *x == 0)).then(|| self.one[0])
    }

    /// The number of low bits that can be set: 0 for the value 0.
    #[must_use]
    pub fn used_bits(&self) -> u32 {
        l::highest(&l::not(&self.zero, self.w)).map_or(0, |h| h + 1)
    }

    /// Makes the known bits and the interval agree, and drops both on a contradiction (which
    /// only a value that is never seen can have).
    pub fn tighten(&mut self) {
        let w = self.w;
        if !l::is_zero(&l::and(&self.zero, &self.one)) {
            *self = Fv::full(w);
            return;
        }
        if w > 64 {
            return;
        }
        let m = wmax(w);
        self.lo = self.lo.max(self.one[0]);
        self.hi = self.hi.min(!self.zero[0] & m);
        if self.lo > self.hi {
            *self = Fv::full(w);
            return;
        }
        let x = self.lo ^ self.hi;
        let top = if x == 0 {
            m
        } else {
            let h = x.ilog2();
            if h >= 63 { 0 } else { !((2u64 << h) - 1) & m }
        };
        self.one[0] |= self.lo & top;
        self.zero[0] |= !self.lo & top & m;
        self.lo = self.lo.max(self.one[0]);
        self.hi = self.hi.min(!self.zero[0] & m);
    }

    fn with_iv(mut self, iv: Option<(u64, u64)>) -> Fv {
        if self.w <= 64
            && let Some((lo, hi)) = iv
        {
            self.lo = self.lo.max(lo);
            self.hi = self.hi.min(hi);
        }
        self.tighten();
        self
    }

    fn from_kb(w: u32, zero: Vec<u64>, one: Vec<u64>) -> Fv {
        let mut f = Fv {
            hi: if w <= 64 { wmax(w) } else { u64::MAX },
            lo: 0,
            w,
            zero,
            one,
        };
        f.tighten();
        f
    }

    fn msb(&self) -> Option<bool> {
        let i = self.w - 1;
        if l::bit(&self.zero, i) {
            Some(false)
        } else if l::bit(&self.one, i) {
            Some(true)
        } else {
            None
        }
    }
}

/// The result of an op over the facts of its operands. `mutant` is the rule to break, if any.
#[must_use]
pub fn transfer(kind: OpKind, attr: [u32; 2], w: u32, a: &[&Fv], mutant: Option<R>) -> Fv {
    let m = |r: R| mutant == Some(r);
    match kind {
        OpKind::Add => {
            let mut acc = a[0].clone();
            for b in &a[1..] {
                acc = add2(&acc, b, w, Some(false), m(R::AddKnown), m(R::AddRange));
            }
            acc
        }
        OpKind::Sub => sub2(a[0], a[1], w, m(R::SubKnown), m(R::SubRange)),
        OpKind::Neg => {
            let zero = Fv::konst(&Bits::zero(w));
            if m(R::NegKnown) {
                Fv::from_kb(w, a[0].one.clone(), a[0].zero.clone())
            } else {
                sub2(&zero, a[0], w, false, false)
            }
        }
        OpKind::Mul => mul2(a[0], a[1], w, m(R::MulTrailing), m(R::MulRange)),
        OpKind::DivU | OpKind::ModU => div(kind, a[0], a[1], w, m(R::DivRange), m(R::ModRange)),
        OpKind::And => {
            let (mut zero, mut one) = (l::zeros(w), l::ones(w));
            for x in a {
                zero = l::or(&zero, &x.zero);
                one = if m(R::AndKnown) {
                    l::or(&one, &x.one)
                } else {
                    l::and(&one, &x.one)
                };
            }
            if m(R::AndKnown) {
                one = l::and_not(&one, &zero);
            }
            let hi = a.iter().map(|x| x.hi).min().unwrap_or(u64::MAX);
            Fv::from_kb(w, zero, one).with_iv(Some((0, hi)))
        }
        OpKind::Or => {
            let (mut zero, mut one) = (l::ones(w), l::zeros(w));
            for x in a {
                zero = if m(R::OrKnown) {
                    l::or(&zero, &x.zero)
                } else {
                    l::and(&zero, &x.zero)
                };
                one = l::or(&one, &x.one);
            }
            if m(R::OrKnown) {
                zero = l::and_not(&zero, &one);
            }
            let lo = a.iter().map(|x| x.lo).max().unwrap_or(0);
            Fv::from_kb(w, zero, one).with_iv(Some((lo, u64::MAX)))
        }
        OpKind::Xor => {
            let mut known = if m(R::XorKnown) {
                l::zeros(w)
            } else {
                l::ones(w)
            };
            let mut val = l::zeros(w);
            for x in a {
                let k = l::or(&x.zero, &x.one);
                known = if m(R::XorKnown) {
                    l::or(&known, &k)
                } else {
                    l::and(&known, &k)
                };
                val = l::xor(&val, &x.one);
            }
            Fv::from_kb(w, l::and_not(&known, &val), l::and(&known, &val))
        }
        OpKind::Not => {
            if m(R::NotKnown) {
                a[0].clone()
            } else {
                Fv::from_kb(w, a[0].one.clone(), a[0].zero.clone())
            }
        }
        OpKind::AndR | OpKind::OrR | OpKind::XorR => reduce(kind, a[0], m(R::ReduceKnown)),
        OpKind::Icmp => icmp(
            Pred::from_code(attr[0]),
            a[0],
            a[1],
            m(R::EqKnown),
            m(R::OrderKnown),
        ),
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => shift(kind, a[0], a[1], w, mutant),
        OpKind::Slice => {
            let at = attr[0] + u32::from(m(R::SliceKnown));
            let f = Fv::from_kb(
                w,
                l::extract(&a[0].zero, at, w),
                l::extract(&a[0].one, at, w),
            );
            if attr[0] == 0 && a[0].w <= 64 && a[0].hi <= wmax(w) {
                f.with_iv(Some((a[0].lo, a[0].hi)))
            } else {
                f
            }
        }
        OpKind::Concat => {
            let (mut zero, mut one) = (l::zeros(w), l::zeros(w));
            let (mut lo, mut hi) = (0u64, 0u64);
            let mut at = w;
            let ordered: Vec<&&Fv> = if m(R::ConcatKnown) {
                a.iter().rev().collect()
            } else {
                a.iter().collect()
            };
            for x in ordered {
                at -= x.w;
                l::insert(&mut zero, at, &x.zero, x.w);
                l::insert(&mut one, at, &x.one, x.w);
                if w <= 64 {
                    lo |= x.lo << at;
                    hi |= x.hi << at;
                }
            }
            let f = Fv::from_kb(w, zero, one);
            f.with_iv((w <= 64).then_some((lo, hi)))
        }
        OpKind::Replicate => {
            let (mut zero, mut one) = (l::zeros(w), l::zeros(w));
            let copies = if m(R::ReplicateKnown) { 1 } else { attr[0] };
            for i in 0..copies {
                l::insert(&mut zero, i * a[0].w, &a[0].zero, a[0].w);
                l::insert(&mut one, i * a[0].w, &a[0].one, a[0].w);
            }
            if m(R::ReplicateKnown) {
                // The copies that are not made read as known zero.
                let mut z = l::ones(w);
                z = l::and_not(&z, &one);
                zero = z;
            }
            Fv::from_kb(w, zero, one)
        }
        OpKind::Zext => {
            let (mut zero, mut one) = (l::zeros(w), l::zeros(w));
            l::insert(&mut zero, 0, &a[0].zero, a[0].w);
            l::insert(&mut one, 0, &a[0].one, a[0].w);
            if m(R::ZextKnown) {
                l::set_range(&mut one, a[0].w, w - a[0].w);
            } else {
                l::set_range(&mut zero, a[0].w, w - a[0].w);
            }
            let f = Fv::from_kb(w, zero, one);
            if m(R::ZextKnown) {
                return f;
            }
            f.with_iv((w <= 64).then_some((a[0].lo, a[0].hi)))
        }
        OpKind::Sext => {
            let (mut zero, mut one) = (l::zeros(w), l::zeros(w));
            l::insert(&mut zero, 0, &a[0].zero, a[0].w);
            l::insert(&mut one, 0, &a[0].one, a[0].w);
            let fill = a[0].w..w;
            let sign = if m(R::SextKnown) {
                Some(false)
            } else {
                a[0].msb()
            };
            match sign {
                Some(false) => l::set_range(&mut zero, fill.start, fill.len() as u32),
                Some(true) => l::set_range(&mut one, fill.start, fill.len() as u32),
                None => {}
            }
            let f = Fv::from_kb(w, zero, one);
            if w <= 64 && sign == Some(false) {
                f.with_iv(Some((a[0].lo, a[0].hi)))
            } else {
                f
            }
        }
        OpKind::Mux => {
            let (s, t, f) = (a[0], a[1], a[2]);
            match s.small_value() {
                Some(1) => t.clone(),
                Some(_) => f.clone(),
                None => {
                    let (zero, one) = if m(R::MuxKnown) {
                        let one = l::or(&t.one, &f.one);
                        (l::and_not(&l::or(&t.zero, &f.zero), &one), one)
                    } else {
                        (l::and(&t.zero, &f.zero), l::and(&t.one, &f.one))
                    };
                    let r = Fv::from_kb(w, zero, one);
                    if m(R::MuxKnown) {
                        return r;
                    }
                    r.with_iv((w <= 64).then_some((t.lo.min(f.lo), t.hi.max(f.hi))))
                }
            }
        }
        OpKind::OnehotMux => {
            let sel = a[0];
            let one_hot = sel.is_known() && l::popcount(&sel.one) == 1;
            if one_hot && !m(R::OnehotFull) {
                let i = l::lowest(&sel.one).unwrap_or(0) as usize;
                a[1 + i].clone()
            } else if m(R::OnehotFull) {
                let mut zero = l::ones(w);
                let mut one = l::ones(w);
                for d in &a[1..] {
                    zero = l::and(&zero, &d.zero);
                    one = l::and(&one, &d.one);
                }
                Fv::from_kb(w, zero, one)
            } else {
                Fv::full(w)
            }
        }
        _ => Fv::full(w),
    }
}

fn iv_add(a: &Fv, b: &Fv, w: u32, wrong: bool) -> Option<(u64, u64)> {
    if w > 64 {
        return None;
    }
    let mx = 1u128 << w;
    let lo = u128::from(a.lo) + u128::from(b.lo);
    let hi = if wrong {
        lo
    } else {
        u128::from(a.hi) + u128::from(b.hi)
    };
    if hi < mx {
        Some((lo as u64, hi as u64))
    } else if lo >= mx {
        Some(((lo - mx) as u64, (hi - mx) as u64))
    } else {
        None
    }
}

fn add2(a: &Fv, b: &Fv, w: u32, cin: Option<bool>, wrong_kb: bool, wrong_iv: bool) -> Fv {
    let (zero, one) = add_known(a, b, w, cin, wrong_kb);
    Fv::from_kb(w, zero, one).with_iv(iv_add(a, b, w, wrong_iv))
}

fn add_known(a: &Fv, b: &Fv, w: u32, cin: Option<bool>, wrong: bool) -> (Vec<u64>, Vec<u64>) {
    let max_a = l::not(&a.zero, w);
    let max_b = l::not(&b.zero, w);
    let cin = if wrong { Some(true) } else { cin };
    let carry_zero = cin == Some(false);
    let carry_one = cin == Some(true);
    let possible_zero = l::add(&max_a, &max_b, w, !carry_zero);
    let possible_one = l::add(&a.one, &b.one, w, carry_one);
    let carry_known_zero = l::not(&l::xor(&l::xor(&possible_zero, &a.zero), &b.zero), w);
    let carry_known_one = l::xor(&l::xor(&possible_one, &a.one), &b.one);
    let known_a = l::or(&a.zero, &a.one);
    let known_b = l::or(&b.zero, &b.one);
    let carry_known = l::or(&carry_known_zero, &carry_known_one);
    let known = l::and(&l::and(&known_a, &known_b), &carry_known);
    (
        l::and(&l::not(&possible_zero, w), &known),
        l::and(&possible_one, &known),
    )
}

fn sub2(a: &Fv, b: &Fv, w: u32, wrong_kb: bool, wrong_iv: bool) -> Fv {
    let nb = Fv {
        w,
        zero: b.one.clone(),
        one: b.zero.clone(),
        lo: 0,
        hi: 0,
    };
    let (zero, one) = add_known(a, &nb, w, Some(!wrong_kb), false);
    let iv = if w > 64 {
        None
    } else {
        let mx = 1u128 << w;
        let (alo, ahi, blo, bhi) = if wrong_iv {
            (a.lo, a.hi, b.hi, b.lo)
        } else {
            (a.lo, a.hi, b.lo, b.hi)
        };
        let (alo, ahi, blo, bhi) = (
            u128::from(alo),
            u128::from(ahi),
            u128::from(blo),
            u128::from(bhi),
        );
        if alo >= bhi {
            Some(((alo - bhi) as u64, ahi.saturating_sub(blo) as u64))
        } else if ahi < blo {
            Some(((alo + mx - bhi) as u64, (ahi + mx - blo) as u64))
        } else {
            None
        }
    };
    Fv::from_kb(w, zero, one).with_iv(iv)
}

fn trailing(f: &Fv) -> u32 {
    l::lowest(&l::not(&f.zero, f.w)).unwrap_or(f.w)
}

fn mul2(a: &Fv, b: &Fv, w: u32, wrong_tz: bool, wrong_iv: bool) -> Fv {
    let tz = (trailing(a) + trailing(b) + u32::from(wrong_tz)).min(w);
    let zero = l::low(w, tz);
    let iv = if w > 64 {
        None
    } else {
        let mx = 1u128 << w;
        let hi = u128::from(a.hi).checked_mul(u128::from(b.hi));
        let hi = if wrong_iv {
            Some(u128::from(a.hi) + u128::from(b.hi))
        } else {
            hi
        };
        hi.filter(|h| *h < mx)
            .map(|h| (a.lo.wrapping_mul(b.lo), h as u64))
    };
    Fv::from_kb(w, zero, l::zeros(w)).with_iv(iv)
}

fn div(kind: OpKind, a: &Fv, b: &Fv, w: u32, wrong_div: bool, wrong_mod: bool) -> Fv {
    // A divisor that may be 0 gives a free value.
    if w > 64 || b.lo == 0 {
        return Fv::full(w);
    }
    let iv = if kind == OpKind::DivU {
        let hi = if wrong_div { a.hi / b.hi } else { a.hi / b.lo };
        (a.lo / b.hi, hi)
    } else if a.hi < b.lo {
        (a.lo, a.hi)
    } else {
        let bound = if wrong_mod {
            b.hi.saturating_sub(2)
        } else {
            b.hi - 1
        };
        (0, a.hi.min(bound))
    };
    Fv::full(w).with_iv(Some(iv))
}

fn reduce(kind: OpKind, a: &Fv, wrong: bool) -> Fv {
    let all_known = a.is_known();
    let any_zero = !l::is_zero(&a.zero);
    let any_one = !l::is_zero(&a.one);
    let parity = l::popcount(&a.one) % 2 == 1;
    let bit = match kind {
        OpKind::AndR => {
            if wrong && any_one {
                Some(true)
            } else if any_zero {
                Some(false)
            } else if all_known {
                Some(true)
            } else {
                None
            }
        }
        OpKind::OrR => {
            if any_one {
                Some(true)
            } else if l::is_ones(&a.zero, a.w) {
                Some(false)
            } else {
                None
            }
        }
        _ => all_known.then_some(parity),
    };
    match bit {
        Some(true) => Fv::konst(&Bits::from_u64(1, 1).unwrap_or_else(|_| Bits::zero(1))),
        Some(false) => Fv::konst(&Bits::zero(1)),
        None => Fv::full(1),
    }
}

/// The signed or unsigned range of `f` as `i128`.
fn range(f: &Fv, signed: bool) -> (i128, i128) {
    let (lo, hi) = (i128::from(f.lo), i128::from(f.hi));
    if !signed {
        return (lo, hi);
    }
    let half = 1i128 << (f.w - 1);
    let full = 1i128 << f.w;
    if hi < half {
        (lo, hi)
    } else if lo >= half {
        (lo - full, hi - full)
    } else {
        (-half, half - 1)
    }
}

fn icmp(pred: Option<Pred>, a: &Fv, b: &Fv, wrong_eq: bool, wrong_ord: bool) -> Fv {
    let yes = || Fv::konst(&Bits::from_u64(1, 1).unwrap_or_else(|_| Bits::zero(1)));
    let no = || Fv::konst(&Bits::zero(1));
    let Some(p) = pred else {
        return Fv::full(1);
    };
    let wide = a.w > 64;
    let (signed, kind) = match p {
        Pred::Eq | Pred::Ne => (false, 0),
        Pred::Ult | Pred::Ule | Pred::Ugt | Pred::Uge => (false, 1),
        Pred::Slt | Pred::Sle | Pred::Sgt | Pred::Sge => (true, 1),
    };
    if kind == 0 {
        let differ = if wrong_eq {
            l::and(&a.zero, &b.zero)
        } else {
            l::or(&l::and(&a.zero, &b.one), &l::and(&a.one, &b.zero))
        };
        let disjoint = !wide && (a.hi < b.lo || b.hi < a.lo);
        let same = a.is_known() && b.is_known() && a.one == b.one;
        let eq = if !l::is_zero(&differ) || disjoint {
            Some(false)
        } else if same {
            Some(true)
        } else {
            None
        };
        return match (eq, p == Pred::Ne) {
            (Some(e), ne) => {
                if e == ne {
                    no()
                } else {
                    yes()
                }
            }
            _ => Fv::full(1),
        };
    }
    if wide {
        return Fv::full(1);
    }
    let (alo, ahi) = range(a, signed);
    let (blo, bhi) = range(b, signed);
    let always_lt = if wrong_ord { ahi <= blo } else { ahi < blo };
    let always_ge = alo >= bhi;
    let (always_le, always_gt) = (ahi <= blo, alo > bhi);
    let (t, f) = match p {
        Pred::Ult | Pred::Slt => (always_lt, always_ge),
        Pred::Ule | Pred::Sle => (always_le, always_gt),
        Pred::Ugt | Pred::Sgt => (always_gt, always_le),
        _ => (always_ge, always_lt),
    };
    if t {
        yes()
    } else if f {
        no()
    } else {
        Fv::full(1)
    }
}

fn shift(kind: OpKind, a: &Fv, b: &Fv, w: u32, mutant: Option<R>) -> Fv {
    let m = |r: R| mutant == Some(r);
    // The amount: a value of at most 64 bits, or "at least the width".
    let known = b.is_known();
    let amount = b
        .small_value()
        .map_or(u64::from(w), |c| c.min(u64::from(w)));
    let c = amount as u32;
    if known {
        return match kind {
            OpKind::Shl => {
                let mut zero = l::shl(&a.zero, w, c);
                let one = l::shl(&a.one, w, c);
                l::set_range(&mut zero, 0, c.min(w));
                if m(R::ShlKnown) {
                    let mut o = one;
                    l::set_range(&mut o, 0, c.min(w));
                    return Fv::from_kb(w, l::and_not(&zero, &o), o);
                }
                Fv::from_kb(w, zero, one)
            }
            OpKind::ShrU => {
                let mut zero = l::shr(&a.zero, w, c);
                let mut one = l::shr(&a.one, w, c);
                let fill = w - c.min(w);
                if m(R::ShrUKnown) {
                    l::set_range(&mut one, fill, c.min(w));
                    zero = l::and_not(&zero, &one);
                } else {
                    l::set_range(&mut zero, fill, c.min(w));
                }
                Fv::from_kb(w, zero, one)
            }
            _ => {
                let sign = a.msb();
                let mut zero = l::shr(&a.zero, w, c);
                let mut one = l::shr(&a.one, w, c);
                let fill_at = w - c.min(w);
                let fill = c.min(w);
                // `c >= w` leaves only the sign fill.
                if c >= w {
                    zero = l::zeros(w);
                    one = l::zeros(w);
                }
                let sign = if m(R::ShrSKnown) { Some(false) } else { sign };
                match sign {
                    Some(false) => l::set_range(&mut zero, fill_at, fill),
                    Some(true) => l::set_range(&mut one, fill_at, fill),
                    None => {}
                }
                Fv::from_kb(w, zero, one)
            }
        };
    }
    match kind {
        OpKind::Shl => {
            let tz = trailing(a);
            let zero = l::low(w, tz);
            let iv = (w <= 64 && b.hi < u64::from(w)).then(|| {
                let (blo, bhi) = if m(R::ShiftRange) {
                    (b.hi, b.lo)
                } else {
                    (b.lo, b.hi)
                };
                let hi = u128::from(a.hi) << bhi;
                (hi < (1u128 << w)).then(|| ((u128::from(a.lo) << blo) as u64, hi as u64))
            });
            Fv::from_kb(w, zero, l::zeros(w)).with_iv(iv.flatten())
        }
        OpKind::ShrU => {
            let iv = (w <= 64).then(|| {
                let sh = |x: u64, s: u64| if s >= 64 { 0 } else { x >> s };
                let (blo, bhi) = if m(R::ShiftRange) {
                    (b.hi, b.lo)
                } else {
                    (b.lo, b.hi)
                };
                (sh(a.lo, bhi), sh(a.hi, blo))
            });
            Fv::full(w).with_iv(iv)
        }
        _ => {
            // The sign bit of the result is the sign bit of the value.
            let mut zero = l::zeros(w);
            let mut one = l::zeros(w);
            match a.msb() {
                Some(false) => l::put(&mut zero, w - 1, true),
                Some(true) => l::put(&mut one, w - 1, true),
                None => {}
            }
            let f = Fv::from_kb(w, zero, one);
            if w <= 64 && a.msb() == Some(false) {
                let sh = |x: u64, s: u64| if s >= 64 { 0 } else { x >> s };
                f.with_iv(Some((sh(a.lo, b.hi), sh(a.hi, b.lo))))
            } else {
                f
            }
        }
    }
}
