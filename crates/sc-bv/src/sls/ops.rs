//! Inverse and consistent values of the operators.
//!
//! For an operator `o`, an operand position `pos` and a target `t`, an inverse value is a value
//! of the operand at `pos` that makes `o` equal to `t` with the other operands as they are. The
//! operator is invertible at `pos` when one exists; [`inverse`] returns `None` when it does not.
//! A consistent value is one for which some values of the other operands give `t`; it exists for
//! every core operator, and [`consistent`] returns one.
//!
//! The conditions are those of Niemetz, Preiner and Biere (FMSD 2017) and the code of
//! `src/lib/ls/bv/bitvector_node.cpp` of Bitwuzla 0.9.1 (MIT, see `LICENSE-BITWUZLA`), without
//! the constant bits of an operand. Each is exact: it is tested against all operands of widths
//! 1 to 4.

use super::rng::Rng;
use crate::term::Op;
use crate::value::Bv;

/// The probability, in parts of 1000, that an extract keeps the bits of its operand that the
/// target does not set.
const KEEP: u64 = 500;

fn one(w: u32) -> Bv {
    Bv::from_u64(w, 1)
}

fn small(w: u32, v: u32) -> Bv {
    Bv::from_u64(w, u64::from(v))
}

/// The shift amount, or `None` when it is the width or more.
fn amount(x: &Bv) -> Option<u32> {
    let l = x.limbs();
    (l[1..].iter().all(|&v| v == 0) && l[0] < u64::from(x.width())).then_some(l[0] as u32)
}

/// The value with the `k` lowest bits set.
fn low_bits(w: u32, k: u32) -> Bv {
    Bv::ones(w).lshr_by(w - k)
}

/// A value with `k` random low bits and 0 above.
fn rand_low(rng: &mut Rng, w: u32, k: u32) -> Bv {
    rng.bv(w).and(&low_bits(w, k))
}

fn with_msb(x: &Bv, b: bool) -> Bv {
    let m = Bv::one_hot(x.width(), x.width() - 1);
    if b { x.or(&m) } else { x.and(&m.not()) }
}

/// The inverse of an odd number modulo `2^width`.
fn modinv(a: &Bv) -> Bv {
    let w = a.width();
    let two = small(w, 2);
    let mut x = a.clone();
    let mut bits = 3;
    while bits < w {
        x = x.mul(&two.sub(&a.mul(&x)));
        bits *= 2;
    }
    x
}

/// `a * b` when it does not overflow.
fn mul_no_overflow(a: &Bv, b: &Bv) -> Option<Bv> {
    let p = a.mul(b);
    (a.is_zero() || p.udiv(a) == *b).then_some(p)
}

/// A value of `x < s` (`pos` 0) or `s < x` (`pos` 1) being `t`.
fn ult_inverse(pos: usize, t: bool, s: &Bv, rng: &mut Rng) -> Option<Bv> {
    let w = s.width();
    let (zero, ones) = (Bv::zero(w), Bv::ones(w));
    match (pos, t) {
        (0, true) => (!s.is_zero()).then(|| rng.bv_between(&zero, &s.sub(&one(w)))),
        (0, false) => Some(rng.bv_between(s, &ones)),
        (_, true) => (!s.is_ones()).then(|| rng.bv_between(&s.add(&one(w)), &ones)),
        (_, false) => Some(rng.bv_between(&zero, s)),
    }
}

/// A value of `s >> x = t` for the shift amount `x`.
fn lshr_amount_inverse(s: &Bv, t: &Bv, rng: &mut Rng) -> Option<Bv> {
    let w = s.width();
    if t.is_zero() {
        if s.is_zero() {
            return Some(rng.bv(w));
        }
        let min = small(w, w - s.leading_zeros());
        return Some(rng.bv_between(&min, &Bv::ones(w)));
    }
    let (cs, ct) = (s.leading_zeros(), t.leading_zeros());
    (cs <= ct && s.lshr_by(ct - cs) == *t).then(|| small(w, ct - cs))
}

/// A value of `s << x = t` for the shift amount `x`.
fn shl_amount_inverse(s: &Bv, t: &Bv, rng: &mut Rng) -> Option<Bv> {
    let w = s.width();
    if t.is_zero() {
        if s.is_zero() {
            return Some(rng.bv(w));
        }
        let min = small(w, w - s.trailing_zeros());
        return Some(rng.bv_between(&min, &Bv::ones(w)));
    }
    let (cs, ct) = (s.trailing_zeros(), t.trailing_zeros());
    (cs <= ct && s.shl_by(ct - cs) == *t).then(|| small(w, ct - cs))
}

fn flip_sign(x: &Bv) -> Bv {
    x.xor(&Bv::one_hot(x.width(), x.width() - 1))
}

fn mul_inverse(t: &Bv, s: &Bv, rng: &mut Rng) -> Option<Bv> {
    let w = t.width();
    if s.is_zero() {
        return t.is_zero().then(|| rng.bv(w));
    }
    let c = s.trailing_zeros();
    if t.trailing_zeros() < c {
        return None;
    }
    let y = t.lshr_by(c).mul(&modinv(&s.lshr_by(c)));
    let keep = low_bits(w, w - c);
    Some(y.and(&keep).or(&rng.bv(w).and(&keep.not())))
}

fn udiv_inverse(pos: usize, t: &Bv, s: &Bv, rng: &mut Rng) -> Option<Bv> {
    let w = t.width();
    if pos == 0 {
        if s.is_zero() {
            return t.is_ones().then(|| rng.bv(w));
        }
        let p = mul_no_overflow(s, t)?;
        if rng.flip() {
            return Some(p);
        }
        let sum = p.add(s);
        let hi = if sum.ult(&p) {
            Bv::ones(w)
        } else {
            sum.sub(&one(w))
        };
        return Some(rng.bv_between(&p, &hi));
    }
    if t.is_ones() {
        return Some(if s.is_ones() && rng.flip() {
            one(w)
        } else {
            Bv::zero(w)
        });
    }
    let (min, max) = if t.is_zero() {
        (s.add(&one(w)), Bv::ones(w))
    } else {
        (s.udiv(&t.add(&one(w))).add(&one(w)), s.udiv(t))
    };
    // `min` wraps to 0 only for s = ones and t = 0, where no divisor exists.
    if min.is_zero() || max.ult(&min) {
        return None;
    }
    Some(if rng.flip() {
        max
    } else {
        rng.bv_between(&min, &max)
    })
}

fn urem_inverse(pos: usize, t: &Bv, s: &Bv, rng: &mut Rng) -> Option<Bv> {
    let w = t.width();
    if pos == 0 {
        if s.is_zero() {
            return Some(t.clone());
        }
        if !t.ult(s) {
            return None;
        }
        if rng.flip() {
            return Some(t.clone());
        }
        let k = rng.bv_between(&Bv::zero(w), &Bv::ones(w).sub(t).udiv(s));
        return Some(t.add(&k.mul(s)));
    }
    if t == s {
        return Some(if s.is_ones() || rng.flip() {
            Bv::zero(w)
        } else {
            rng.bv_between(&s.add(&one(w)), &Bv::ones(w))
        });
    }
    let d = s.sub(t);
    (t.ult(s) && t.ult(&d)).then_some(d)
}

/// The value of the operand at `pos` that makes `op` equal to `t`, or `None` when no value does.
///
/// `val` holds the values of all operands, the one at `pos` included: it is the current value
/// that a free choice keeps. `lo` is the lowest bit of an extract.
///
/// # Panics
///
/// For an operator after [`Op::Extract`] in the order of the operators.
#[must_use]
pub fn inverse(op: Op, lo: u32, pos: usize, t: &Bv, val: &[&Bv], rng: &mut Rng) -> Option<Bv> {
    let w = val[pos].width();
    let s = val.get(1 - pos.min(1)).copied().unwrap_or(val[pos]);
    match op {
        Op::Not => Some(t.not()),
        Op::Xor => Some(t.xor(s)),
        Op::Add => Some(t.sub(s)),
        Op::And => (t.and(s) == *t).then(|| t.or(&s.not().and(&rng.bv(w)))),
        Op::Eq if t.is_one() => Some(s.clone()),
        Op::Eq => {
            let r = rng.bv(w);
            Some(if r == *s { r.xor(&one(w)) } else { r })
        }
        Op::Mul => mul_inverse(t, s, rng),
        Op::Udiv => udiv_inverse(pos, t, s, rng),
        Op::Urem => urem_inverse(pos, t, s, rng),
        Op::Shl if pos == 0 => match amount(s) {
            None => t.is_zero().then(|| rng.bv(w)),
            Some(k) => (t.trailing_zeros() >= k)
                .then(|| t.lshr_by(k).or(&rand_low(rng, w, k).shl_by(w - k))),
        },
        Op::Shl => shl_amount_inverse(s, t, rng),
        Op::Lshr if pos == 0 => match amount(s) {
            None => t.is_zero().then(|| rng.bv(w)),
            Some(k) => (t.leading_zeros() >= k).then(|| t.shl_by(k).or(&rand_low(rng, w, k))),
        },
        Op::Ashr if pos == 0 => match amount(s) {
            None => (t.is_zero() || t.is_ones()).then(|| with_msb(&rng.bv(w), t.msb())),
            Some(k) => {
                let tl = t.shl_by(k);
                (tl.ashr(&small(w, k)) == *t).then(|| tl.or(&rand_low(rng, w, k)))
            }
        },
        Op::Ashr if s.msb() => lshr_amount_inverse(&s.not(), &t.not(), rng),
        Op::Lshr | Op::Ashr => lshr_amount_inverse(s, t, rng),
        Op::Ult => ult_inverse(pos, t.is_one(), s, rng),
        Op::Slt => ult_inverse(pos, t.is_one(), &flip_sign(s), rng).map(|x| flip_sign(&x)),
        Op::Ite => match pos {
            0 => match (*val[1] == *t, *val[2] == *t) {
                (true, true) => Some(Bv::bit1(rng.flip())),
                (true, false) => Some(Bv::bit1(true)),
                (false, true) => Some(Bv::bit1(false)),
                (false, false) => None,
            },
            1 => {
                if val[0].is_one() {
                    Some(t.clone())
                } else {
                    (*val[2] == *t).then(|| val[1].clone())
                }
            }
            _ => {
                if val[0].is_one() {
                    (*val[1] == *t).then(|| val[2].clone())
                } else {
                    Some(t.clone())
                }
            }
        },
        Op::Concat => {
            let ws = s.width();
            if pos == 0 {
                (t.resize(ws) == *s).then(|| t.extract(ws, w))
            } else {
                (t.extract(w, ws) == *s).then(|| t.resize(w))
            }
        }
        Op::Extract => Some(extract_value(lo, t, val[0], rng)),
        _ => unreachable!("{op:?} is not a core operator"),
    }
}

/// A value of an extract operand with `t` in the bits from `lo`. The other bits keep the current
/// value or are random, all 0 or all 1.
fn extract_value(lo: u32, t: &Bv, cur: &Bv, rng: &mut Rng) -> Bv {
    let w = cur.width();
    let hi = lo + t.width();
    let keep = rng.chance(KEEP);
    let random = !keep && rng.flip();
    let part = |lo: u32, width: u32, rng: &mut Rng| {
        if keep {
            cur.extract(lo, width)
        } else if random {
            rng.bv(width)
        } else if rng.flip() {
            Bv::zero(width)
        } else {
            Bv::ones(width)
        }
    };
    let mut x = t.clone();
    if hi < w {
        x = part(hi, w - hi, rng).concat(&x);
    }
    if lo > 0 {
        x = x.concat(&part(0, lo, rng));
    }
    x
}

fn arith_consistent(op: Op, pos: usize, t: &Bv, rng: &mut Rng) -> Bv {
    let w = t.width();
    let (zero, ones) = (Bv::zero(w), Bv::ones(w));
    match op {
        Op::Mul => {
            if t.is_zero() {
                return rng.bv(w);
            }
            let j = rng.below(u64::from(t.trailing_zeros()) + 1) as u32;
            rng.bv(w).lshr_by(j).or(&one(w)).shl_by(j)
        }
        Op::Udiv if pos == 0 => {
            if t.is_ones() {
                rng.bv(w)
            } else if t.is_zero() {
                rng.bv_between(&zero, &ones.sub(&one(w)))
            } else {
                let y = rng.bv_between(&one(w), &ones.udiv(t));
                let room = ones.sub(&y.mul(t));
                let max_offset = if y.sub(&one(w)).ult(&room) {
                    y.sub(&one(w))
                } else {
                    room
                };
                y.mul(t).add(&rng.bv_between(&zero, &max_offset))
            }
        }
        Op::Udiv => {
            if t.is_ones() {
                Bv::bit1(rng.flip()).resize(w)
            } else if t.is_zero() {
                rng.bv_between(&one(w), &ones)
            } else {
                rng.bv_between(&one(w), &ones.udiv(t))
            }
        }
        Op::Urem if pos == 0 => {
            let double = t.add(t);
            if !double.ult(t) && double.ult(&ones) && rng.flip() {
                rng.bv_between(&double.add(&one(w)), &ones)
            } else {
                t.clone()
            }
        }
        Op::Urem => {
            if t.is_ones() || rng.chance(125) {
                zero
            } else {
                rng.bv_between(&t.add(&one(w)), &ones)
            }
        }
        _ => unreachable!("{op:?}"),
    }
}

fn shift_consistent(op: Op, pos: usize, t: &Bv, rng: &mut Rng) -> Bv {
    let w = t.width();
    let zero = Bv::zero(w);
    match op {
        Op::Shl if pos == 0 => {
            if t.is_zero() {
                return rng.bv(w);
            }
            let k = rng.below(u64::from(t.trailing_zeros()) + 1) as u32;
            t.lshr_by(k).or(&rand_low(rng, w, k).shl_by(w - k))
        }
        Op::Shl => {
            if t.is_zero() {
                rng.bv(w)
            } else {
                rng.bv_between(&zero, &small(w, t.trailing_zeros()))
            }
        }
        Op::Lshr if pos == 0 => {
            if t.is_zero() {
                return rng.bv(w);
            }
            let k = rng.below(u64::from(t.leading_zeros()) + 1) as u32;
            t.shl_by(k).or(&rand_low(rng, w, k))
        }
        Op::Lshr => {
            if t.is_zero() {
                rng.bv(w)
            } else {
                rng.bv_between(&zero, &small(w, t.leading_zeros()))
            }
        }
        Op::Ashr if pos == 0 => {
            if t.is_zero() || t.is_ones() {
                return with_msb(&rng.bv(w), t.msb());
            }
            let run = if t.msb() {
                t.not().leading_zeros()
            } else {
                t.leading_zeros()
            };
            let k = rng.below(u64::from(run)) as u32;
            t.shl_by(k).or(&rand_low(rng, w, k))
        }
        Op::Ashr => {
            if t.is_zero() || t.is_ones() {
                return rng.bv(w);
            }
            let run = if t.msb() {
                t.not().leading_zeros()
            } else {
                t.leading_zeros()
            };
            rng.bv_between(&zero, &small(w, run - 1))
        }
        _ => unreachable!("{op:?}"),
    }
}

/// A value of the operand at `pos` for which values of the other operands give `t`.
///
/// # Panics
///
/// For an operator after [`Op::Extract`] in the order of the operators.
#[must_use]
pub fn consistent(op: Op, lo: u32, pos: usize, t: &Bv, val: &[&Bv], rng: &mut Rng) -> Bv {
    let w = val[pos].width();
    let (zero, ones) = (Bv::zero(w), Bv::ones(w));
    match op {
        Op::Not => t.not(),
        Op::Xor | Op::Add | Op::Eq => rng.bv(w),
        Op::And => t.or(&rng.bv(w)),
        Op::Mul | Op::Udiv | Op::Urem => arith_consistent(op, pos, t, rng),
        Op::Shl | Op::Lshr | Op::Ashr => shift_consistent(op, pos, t, rng),
        Op::Ult | Op::Slt => {
            if !t.is_one() {
                return rng.bv(w);
            }
            let (lo_v, hi_v) = if pos == 0 {
                (zero, ones.sub(&one(w)))
            } else {
                (one(w), ones)
            };
            let x = rng.bv_between(&lo_v, &hi_v);
            // For a signed comparison the range is taken on the flipped value.
            if op == Op::Slt { flip_sign(&x) } else { x }
        }
        Op::Ite => {
            if pos == 0 {
                Bv::bit1(rng.flip())
            } else if (pos == 1) == val[0].is_one() {
                t.clone()
            } else {
                val[pos].clone()
            }
        }
        Op::Concat => {
            let ws = val[1 - pos].width();
            if pos == 0 {
                t.extract(ws, w)
            } else {
                t.resize(w)
            }
        }
        Op::Extract => extract_value(lo, t, val[0], rng),
        _ => unreachable!("{op:?} is not a core operator"),
    }
}
