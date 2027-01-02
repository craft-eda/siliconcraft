//! The analysis of `narrow` (`craft_word::facts`): one unit test for each rule, with a positive
//! case that shows what it knows, a negative case where it must know nothing, and a mutation of
//! the rule that the oracle must reject.
//!
//! The oracle. A module is copied with every free value of the format page as an input shared by
//! its readers (an `undef`, a division by zero, a `onehot_mux` whose select is not one-hot).
//! At widths 1 to 4 the reference evaluator runs it on every input and every choice of the free
//! values and checks, for every value, that each known bit holds and that the value is in its
//! interval. A demanded mask is checked by the probe: the value is replaced by `(v & D) | (x &
//! !D)` for an arbitrary `x`, and no output may change. At widths 8 and 16 the same claims are
//! outputs of a module that is proved equal to constants by SAT on the lowered circuits. A rule
//! with a mutation fails the exhaustive check on some case.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b are operands, s a select, t a one-hot select, w a width, k a split"
)]

use craft_word::facts::forward::Fv;
use craft_word::{
    Bits, Evaluator, FactRule, Facts, FoldGraph, OpKind, OpSpec, Pred, ValueId, ValueRank, WordIr,
};

use crate::common::word_oracle::{
    B, Free, copy, inputs_of, try_exhaustive, try_proved_equal, value,
};

// ---- the cases ---------------------------------------------------------------------------------

/// The operands of a case: `a` and `b` of the width under test, `s` of one bit, `t` of two.
pub struct Ops {
    pub w: u32,
    pub a: ValueId,
    pub b: ValueId,
    pub s: ValueId,
    pub t: ValueId,
}

pub type Build<'a> = &'a dyn Fn(&mut B, &Ops) -> Vec<ValueId>;

pub fn module(w: u32, build: Build<'_>) -> Option<(B, Ops, Vec<ValueId>)> {
    let mut b = B::new();
    let o = Ops {
        w,
        a: b.input("a", w),
        b: b.input("b", w),
        s: b.input("s", 1),
        t: b.input("t", 2),
    };
    let outs = build(&mut b, &o);
    if outs.is_empty() {
        return None;
    }
    for (i, v) in outs.iter().enumerate() {
        b.out(&format!("o{i}"), *v);
    }
    Some((b, o, outs))
}

pub fn low(k: u32) -> u64 {
    if k >= 64 { u64::MAX } else { (1u64 << k) - 1 }
}

// ---- reading the facts -------------------------------------------------------------------------

pub struct View {
    pub facts: Facts,
    rank: ValueRank,
}

pub fn view(ir: &WordIr, mutant: Option<FactRule>) -> View {
    let m = ir.modules()[0];
    let g = FoldGraph::load(ir, m);
    let facts = Facts::compute(&g.dense(), mutant);
    let rank = ValueRank::of_results(ir, &ir.ops_of(m));
    View { facts, rank }
}

impl View {
    pub fn node(&self, v: ValueId) -> u32 {
        self.rank.rank(v.raw()).unwrap()
    }

    pub fn fv(&self, v: ValueId) -> &Fv {
        self.facts.of(self.node(v))
    }

    /// The known zeros of a value of at most 64 bits.
    pub fn zero(&self, v: ValueId) -> u64 {
        self.fv(v).zero[0]
    }

    pub fn one(&self, v: ValueId) -> u64 {
        self.fv(v).one[0]
    }

    pub fn dem(&self, v: ValueId) -> u64 {
        self.facts.demanded(self.node(v))[0]
    }
}

// ---- the oracle --------------------------------------------------------------------------------

/// Every value of the module that an op makes, with one result and no output.
fn values_of(ir: &WordIr) -> Vec<ValueId> {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| ir.op_kind(*o) != OpKind::Output && ir.op_results(*o).len() == 1)
        .map(|o| value(ir, o))
        .collect()
}

/// Known bits and intervals hold for every input and every choice of the free values.
pub fn facts_sound(ir: &WordIr, mutant: Option<FactRule>) -> Result<(), String> {
    let v = view(ir, mutant);
    let c = copy(ir, Free::All, None);
    let m = c.ir.modules()[0];
    let ev = Evaluator::new(&c.ir, m).map_err(|d| format!("{d:?}"))?;
    let inputs = inputs_of(&c.ir);
    let bits: u32 = inputs.iter().map(|(_, _, w)| *w).sum();
    assert!(bits <= 20, "{bits} input bits");
    let vals = values_of(ir);
    for p in 0..1u64 << bits {
        let mut at = 0;
        let mut free = Vec::new();
        for (_, id, w) in &inputs {
            free.push((*id, Bits::from_u64(*w, (p >> at) & low(*w)).unwrap()));
            at += w;
        }
        let got = ev.eval(&free).map_err(|d| format!("{d:?}"))?;
        for orig in &vals {
            let nv = c.map[&orig.raw()];
            let val = &got.iter().find(|(id, _)| *id == nv).unwrap().1;
            if !val.is_known() {
                return Err(format!("{orig:?}: the evaluator gives a care bit 0"));
            }
            let f = v.fv(*orig);
            let w = f.w;
            let x: u64 = (0..w.min(64)).fold(0, |acc, i| acc | u64::from(val.bits.bit(i)) << i);
            if x & f.zero[0] != 0 || (!x & f.one[0]) & low(w) != 0 {
                return Err(format!(
                    "{orig:?} is {x:#x} under pattern {p}, known zero {:#x} one {:#x}",
                    f.zero[0], f.one[0]
                ));
            }
            if w <= 64 && !(f.lo <= x && x <= f.hi) {
                return Err(format!(
                    "{orig:?} is {x:#x} under pattern {p}, interval {:#x}..={:#x}",
                    f.lo, f.hi
                ));
            }
        }
    }
    Ok(())
}

/// A demanded mask: no output changes when the undemanded bits of a value are arbitrary.
pub fn demand_sound(ir: &WordIr, mutant: Option<FactRule>) -> Result<(), String> {
    let v = view(ir, mutant);
    let wide = inputs_of(ir).iter().any(|(_, _, w)| *w > 4);
    for orig in values_of(ir) {
        let w = ir.value_width(orig);
        if w > 16 {
            continue;
        }
        let d = v.dem(orig) & low(w);
        if d == low(w) {
            continue;
        }
        let same = copy(ir, Free::Undef, Some((orig, low(w)))).ir;
        let probed = copy(ir, Free::Undef, Some((orig, d))).ir;
        if wide {
            try_proved_equal(&same, &probed)
                .map_err(|e| format!("{orig:?} demanded {d:#x}: {e}"))?;
        } else {
            try_exhaustive(&same, &probed).map_err(|e| format!("{orig:?} demanded {d:#x}: {e}"))?;
        }
    }
    Ok(())
}

/// The claims of the facts as outputs of a module that must equal constants, by SAT.
fn facts_proved(ir: &WordIr) -> Result<(), String> {
    let v = view(ir, None);
    let c = copy(ir, Free::All, None);
    let mut claims = B {
        ir: c.ir.clone(),
        m: c.ir.modules()[0],
    };
    let mut want = B {
        ir: c.ir.clone(),
        m: c.ir.modules()[0],
    };
    for (i, orig) in values_of(ir).into_iter().enumerate() {
        let f = v.fv(orig);
        let w = f.w;
        let nv = c.map[&orig.raw()];
        let (z, o) = (f.zero[0] & low(w), f.one[0] & low(w));
        let kz = claims.k(w, z);
        let masked = claims.n2(OpKind::And, nv, kz);
        claims.out(&format!("kz{i}"), masked);
        let z0 = want.k(w, 0);
        want.out(&format!("kz{i}"), z0);
        let ko = claims.k(w, o);
        let both = claims.n2(OpKind::And, nv, ko);
        let ok = claims.cmp(Pred::Eq, both, ko);
        claims.out(&format!("ko{i}"), ok);
        let one = want.k(1, 1);
        want.out(&format!("ko{i}"), one);
        let (lo, hi) = (claims.k(w, f.lo), claims.k(w, f.hi));
        let a = claims.cmp(Pred::Uge, nv, lo);
        let b = claims.cmp(Pred::Ule, nv, hi);
        let both = claims.n2(OpKind::And, a, b);
        claims.out(&format!("iv{i}"), both);
        let one = want.k(1, 1);
        want.out(&format!("iv{i}"), one);
    }
    try_proved_equal(&claims.ir, &want.ir)
}

/// What a rule test checks at each width.
pub struct FactCase {
    pub rule: FactRule,
    pub min_w: u32,
    /// Whether the mutation fails the exhaustive check (all do, except where noted).
    pub wide: &'static [u32],
}

impl FactCase {
    pub fn new(rule: FactRule) -> FactCase {
        FactCase {
            rule,
            min_w: 1,
            wide: &[8, 16],
        }
    }

    pub fn from(mut self, w: u32) -> FactCase {
        self.min_w = w;
        self
    }
}

/// Runs a case: `expect` states what the analysis must know at each width; the facts must be
/// sound at widths 1 to 4 and, by SAT, at 8 and 16; the mutation must be unsound at some width.
pub fn fact_case(c: &FactCase, build: Build<'_>, expect: &dyn Fn(&View, &[ValueId], &Ops)) {
    let mut mutant_caught = false;
    for w in c.min_w..=4 {
        let Some((b, o, outs)) = module(w, build) else {
            continue;
        };
        let v = view(&b.ir, None);
        expect(&v, &outs, &o);
        facts_sound(&b.ir, None).unwrap_or_else(|e| panic!("{} at width {w}: {e}", c.rule.name()));
        mutant_caught |= facts_sound(&b.ir, Some(c.rule)).is_err();
    }
    assert!(
        mutant_caught,
        "the mutation of {} passes the oracle at every width",
        c.rule.name()
    );
    for w in c.wide {
        let (b, _, _) = module(*w, build).unwrap();
        facts_proved(&b.ir).unwrap_or_else(|e| panic!("{} at width {w}: {e}", c.rule.name()));
    }
}

/// As [`fact_case`] for a demanded mask.
pub fn demand_case(c: &FactCase, build: Build<'_>, expect: &dyn Fn(&View, &[ValueId], &Ops)) {
    let mut mutant_caught = false;
    for w in c.min_w..=4 {
        let Some((b, o, outs)) = module(w, build) else {
            continue;
        };
        let v = view(&b.ir, None);
        expect(&v, &outs, &o);
        demand_sound(&b.ir, None).unwrap_or_else(|e| panic!("{} at width {w}: {e}", c.rule.name()));
        let mv = view(&b.ir, Some(c.rule));
        let differs = values_of(&b.ir).iter().any(|x| mv.dem(*x) != v.dem(*x));
        mutant_caught |= differs && demand_sound(&b.ir, Some(c.rule)).is_err();
    }
    assert!(
        mutant_caught,
        "the mutation of {} passes the oracle at every width",
        c.rule.name()
    );
    for w in c.wide {
        let (b, _, _) = module(*w, build).unwrap();
        demand_sound(&b.ir, None).unwrap_or_else(|e| panic!("{} at width {w}: {e}", c.rule.name()));
    }
}

// ---- forward rules -----------------------------------------------------------------------------

/// `x` with its low bit set (known 1) and with it cleared (known 0).
fn odd(b: &mut B, x: ValueId, w: u32) -> ValueId {
    let one = b.k(w, 1);
    b.n2(OpKind::Or, x, one)
}

fn even(b: &mut B, x: ValueId, w: u32) -> ValueId {
    let m = b.k(w, low(w) & !1);
    b.n2(OpKind::And, x, m)
}

/// `x` and the low `k` bits: a value below `2^k`.
fn below(b: &mut B, x: ValueId, w: u32, k: u32) -> ValueId {
    let m = b.k(w, low(k));
    b.n2(OpKind::And, x, m)
}

#[test]
fn add_known_has_the_carry_into_each_bit() {
    let c = FactCase::new(FactRule::AddKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (odd(b, o.a, o.w), odd(b, o.b, o.w));
            let (p, q) = (even(b, o.a, o.w), even(b, o.b, o.w));
            // Two known low bits each: `01 + 11` is `00` with a carry out.
            let m = b.k(o.w, low(o.w) & !3);
            let (u, w2) = (b.n2(OpKind::And, o.a, m), b.n2(OpKind::And, o.b, m));
            let (c1, c3) = (b.k(o.w, 1), b.k(o.w, 3));
            let u = b.n2(OpKind::Or, u, c1);
            let w2 = b.n2(OpKind::Or, w2, c3);
            vec![
                b.n2(OpKind::Add, x, y),
                b.nary(OpKind::Add, &[x, y, x]),
                b.n2(OpKind::Add, p, y),
                b.n2(OpKind::Add, o.a, q),
                b.n2(OpKind::Add, u, w2),
                b.n2(OpKind::Add, p, q),
                // Bit 1 known in both, the carry into it not: bit 1 of the sum is not known.
                {
                    let two = b.k(o.w, 2);
                    let nt = b.k(o.w, low(o.w) & !2);
                    let (g, h) = (b.n2(OpKind::Or, o.a, two), b.n2(OpKind::And, o.b, nt));
                    b.n2(OpKind::Add, g, h)
                },
            ]
        },
        &|v, outs, o| {
            if o.w >= 3 {
                assert_eq!(v.zero(outs[4]) & 0b11, 0b11);
            }
            assert_eq!((v.zero(outs[6]) | v.one(outs[6])) & 0b10, 0);
            // odd + odd: bit 0 is 0; odd + odd + odd: bit 0 is 1; even + odd: bit 0 is 1.
            assert_eq!(v.zero(outs[0]) & 1, 1);
            assert_eq!(v.one(outs[1]) & 1, 1);
            assert_eq!(v.one(outs[2]) & 1, 1);
            // The negative: an unknown operand knows nothing of bit 0 or 1.
            assert_eq!(v.zero(outs[3]) | v.one(outs[3]), 0, "{outs:?}");
        },
    );
}

#[test]
fn add_range_follows_the_intervals_when_the_sum_cannot_wrap() {
    let c = FactCase::new(FactRule::AddRange).from(2);
    fact_case(
        &c,
        &|b, o| {
            let k = o.w / 2;
            let (x, y) = (below(b, o.a, o.w, k), below(b, o.b, o.w, k));
            vec![b.n2(OpKind::Add, x, y), b.n2(OpKind::Add, o.a, o.b)]
        },
        &|v, outs, o| {
            let k = o.w / 2;
            assert_eq!(v.fv(outs[0]).hi, 2 * low(k));
            // Unknown operands wrap: the whole range.
            assert_eq!(v.fv(outs[1]).hi, low(o.w));
        },
    );
}

#[test]
fn sub_known_borrows_through_the_complement() {
    let c = FactCase::new(FactRule::SubKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (odd(b, o.a, o.w), even(b, o.b, o.w));
            let (p, q) = (odd(b, o.a, o.w), odd(b, o.b, o.w));
            vec![
                b.n2(OpKind::Sub, x, y),
                b.n2(OpKind::Sub, p, q),
                b.n2(OpKind::Sub, o.a, o.b),
            ]
        },
        &|v, outs, _| {
            assert_eq!(v.one(outs[0]) & 1, 1, "odd - even is odd");
            assert_eq!(v.zero(outs[1]) & 1, 1, "odd - odd is even");
            assert_eq!(v.zero(outs[2]) | v.one(outs[2]), 0);
        },
    );
}

#[test]
fn sub_range_is_the_difference_of_the_ends() {
    let c = FactCase::new(FactRule::SubRange).from(2);
    fact_case(
        &c,
        &|b, o| {
            let k = o.w / 2;
            let big = b.k(o.w, 1 << k);
            let lo = below(b, o.a, o.w, k);
            let x = b.n2(OpKind::Or, lo, big);
            let y = below(b, o.b, o.w, k);
            vec![b.n2(OpKind::Sub, x, y), b.n2(OpKind::Sub, y, x)]
        },
        &|v, outs, o| {
            let k = o.w / 2;
            let f = v.fv(outs[0]);
            assert_eq!((f.lo, f.hi), (1, (2u64 << k) - 1));
            // The reverse always wraps: still an interval, of the wrapped values.
            let r = v.fv(outs[1]);
            assert!(r.lo >= (1u64 << o.w) - ((2u64 << k) - 1));
        },
    );
}

#[test]
fn neg_known_is_zero_minus_the_value() {
    let c = FactCase::new(FactRule::NegKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let x = even(b, o.a, o.w);
            vec![b.n1(OpKind::Neg, x), b.n1(OpKind::Neg, o.a)]
        },
        &|v, outs, _| {
            assert_eq!(v.zero(outs[0]) & 1, 1);
            assert_eq!(v.zero(outs[1]) | v.one(outs[1]), 0);
        },
    );
}

#[test]
fn mul_trailing_zeros_add_up() {
    let c = FactCase::new(FactRule::MulTrailing).from(3);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (even(b, o.a, o.w), even(b, o.b, o.w));
            vec![b.n2(OpKind::Mul, x, y), b.n2(OpKind::Mul, o.a, o.b)]
        },
        &|v, outs, _| {
            assert_eq!(v.zero(outs[0]) & 0b11, 0b11);
            assert_eq!(v.zero(outs[0]) & 0b100, 0);
            assert_eq!(v.zero(outs[1]), 0);
        },
    );
}

#[test]
fn mul_range_is_the_product_of_the_ends_when_it_cannot_wrap() {
    let c = FactCase::new(FactRule::MulRange).from(2);
    fact_case(
        &c,
        &|b, o| {
            let k = o.w / 2;
            let (x, y) = (below(b, o.a, o.w, k), below(b, o.b, o.w, k));
            vec![b.n2(OpKind::Mul, x, y), b.n2(OpKind::Mul, o.a, o.b)]
        },
        &|v, outs, o| {
            let k = o.w / 2;
            assert_eq!(v.fv(outs[0]).hi, low(k) * low(k));
            assert_eq!(v.fv(outs[1]).hi, low(o.w));
        },
    );
}

#[test]
fn divu_by_a_value_that_is_not_zero_has_a_range() {
    let c = FactCase::new(FactRule::DivRange).from(2);
    fact_case(
        &c,
        &|b, o| {
            let two = b.k(o.w, 2);
            let d = b.n2(OpKind::Or, o.b, two);
            vec![b.n2(OpKind::DivU, o.a, d), b.n2(OpKind::DivU, o.a, o.b)]
        },
        &|v, outs, o| {
            assert_eq!(v.fv(outs[0]).hi, low(o.w) / 2);
            // A divisor that may be 0 gives a free value: nothing is known.
            assert_eq!(v.fv(outs[1]).hi, low(o.w));
            assert_eq!(v.fv(outs[1]).lo, 0);
        },
    );
}

#[test]
fn modu_by_a_value_that_is_not_zero_is_below_the_divisor() {
    let c = FactCase::new(FactRule::ModRange).from(2);
    fact_case(
        &c,
        &|b, o| {
            let d = odd(b, o.b, o.w);
            vec![b.n2(OpKind::ModU, o.a, d), b.n2(OpKind::ModU, o.a, o.b)]
        },
        &|v, outs, o| {
            assert_eq!(v.fv(outs[0]).hi, low(o.w) - 1);
            assert_eq!(v.fv(outs[1]).hi, low(o.w));
        },
    );
}

#[test]
fn and_known_zero_from_any_and_one_from_all() {
    let c = FactCase::new(FactRule::AndKnown);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (odd(b, o.a, o.w), odd(b, o.b, o.w));
            let z = even(b, o.a, o.w);
            vec![
                b.n2(OpKind::And, x, y),
                b.n2(OpKind::And, z, o.b),
                b.n2(OpKind::And, x, o.b),
            ]
        },
        &|v, outs, _| {
            assert_eq!(v.one(outs[0]) & 1, 1);
            assert_eq!(v.zero(outs[1]) & 1, 1);
            assert_eq!(v.zero(outs[2]) & 1 | v.one(outs[2]) & 1, 0);
        },
    );
}

#[test]
fn or_known_one_from_any_and_zero_from_all() {
    let c = FactCase::new(FactRule::OrKnown);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (even(b, o.a, o.w), even(b, o.b, o.w));
            let z = odd(b, o.a, o.w);
            vec![
                b.n2(OpKind::Or, x, y),
                b.n2(OpKind::Or, z, o.b),
                b.n2(OpKind::Or, x, o.b),
            ]
        },
        &|v, outs, _| {
            assert_eq!(v.zero(outs[0]) & 1, 1);
            assert_eq!(v.one(outs[1]) & 1, 1);
            assert_eq!(v.zero(outs[2]) & 1 | v.one(outs[2]) & 1, 0);
        },
    );
}

#[test]
fn xor_known_only_where_every_operand_is() {
    let c = FactCase::new(FactRule::XorKnown);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (odd(b, o.a, o.w), odd(b, o.b, o.w));
            vec![b.n2(OpKind::Xor, x, y), b.n2(OpKind::Xor, x, o.b)]
        },
        &|v, outs, _| {
            assert_eq!(v.zero(outs[0]) & 1, 1);
            assert_eq!(v.zero(outs[1]) & 1 | v.one(outs[1]) & 1, 0);
        },
    );
}

#[test]
fn not_known_swaps_the_bits() {
    let c = FactCase::new(FactRule::NotKnown);
    fact_case(
        &c,
        &|b, o| {
            let x = even(b, o.a, o.w);
            vec![b.n1(OpKind::Not, x)]
        },
        &|v, outs, _| {
            assert_eq!(v.one(outs[0]) & 1, 1);
        },
    );
}

#[test]
fn reductions_are_known_when_a_bit_decides() {
    let c = FactCase::new(FactRule::ReduceKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let (e, d) = (even(b, o.a, o.w), odd(b, o.a, o.w));
            vec![
                b.n1(OpKind::AndR, e),
                b.n1(OpKind::OrR, d),
                b.n1(OpKind::AndR, d),
                b.n1(OpKind::OrR, e),
                b.n1(OpKind::XorR, o.a),
            ]
        },
        &|v, outs, _| {
            assert_eq!(v.zero(outs[0]), 1, "and_r with a 0 bit is 0");
            assert_eq!(v.one(outs[1]), 1, "or_r with a 1 bit is 1");
            // The negatives: nothing decides.
            for x in &outs[2..5] {
                assert_eq!(v.zero(*x) | v.one(*x), 0, "{x:?}");
            }
        },
    );
}

#[test]
fn eq_and_ne_are_known_when_a_known_bit_differs() {
    let c = FactCase::new(FactRule::EqKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (odd(b, o.a, o.w), even(b, o.b, o.w));
            let (p, q) = (even(b, o.a, o.w), even(b, o.b, o.w));
            vec![
                b.cmp(Pred::Eq, x, y),
                b.cmp(Pred::Ne, x, y),
                b.cmp(Pred::Eq, p, q),
            ]
        },
        &|v, outs, _| {
            assert_eq!(v.zero(outs[0]), 1);
            assert_eq!(v.one(outs[1]), 1);
            // Two known zeros do not differ.
            assert_eq!(v.zero(outs[2]) | v.one(outs[2]), 0);
        },
    );
}

#[test]
fn order_compares_are_known_when_the_intervals_do_not_overlap() {
    let c = FactCase::new(FactRule::OrderKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let k = o.w / 2;
            let x = below(b, o.a, o.w, k);
            let big = b.k(o.w, 1 << k);
            let y = b.n2(OpKind::Or, o.b, big);
            let edge = b.k(o.w, low(k));
            let z = b.n2(OpKind::Or, o.b, edge);
            vec![
                b.cmp(Pred::Ult, x, y),
                b.cmp(Pred::Uge, x, y),
                b.cmp(Pred::Ule, x, z),
                b.cmp(Pred::Ult, x, z),
            ]
        },
        &|v, outs, _| {
            assert_eq!(v.one(outs[0]), 1);
            assert_eq!(v.zero(outs[1]), 1);
            assert_eq!(v.one(outs[2]), 1);
            // x == z is possible: `ult` is not decided.
            assert_eq!(v.zero(outs[3]) | v.one(outs[3]), 0);
        },
    );
}

#[test]
fn shl_by_a_constant_moves_the_known_bits() {
    let c = FactCase::new(FactRule::ShlKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let x = odd(b, o.a, o.w);
            let one = b.k(o.w, 1);
            let big = b.k(o.w, low(o.w));
            vec![
                b.n2(OpKind::Shl, x, one),
                b.n2(OpKind::Shl, x, big),
                b.n2(OpKind::Shl, o.a, one),
            ]
        },
        &|v, outs, o| {
            assert_eq!(v.zero(outs[0]) & 1, 1);
            assert_eq!(v.one(outs[0]) & 0b10, 0b10);
            // An amount of the width or more gives 0.
            assert_eq!(
                v.fv(outs[1]).value().map(|b| b.bit(0)),
                Some(false),
                "{}",
                o.w
            );
            assert_eq!(v.zero(outs[2]) & 1, 1);
        },
    );
}

#[test]
fn shru_by_a_constant_fills_with_zeros() {
    let c = FactCase::new(FactRule::ShrUKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let one = b.k(o.w, 1);
            vec![b.n2(OpKind::ShrU, o.a, one)]
        },
        &|v, outs, o| {
            assert_eq!(v.zero(outs[0]) >> (o.w - 1) & 1, 1);
        },
    );
}

#[test]
fn shrs_by_a_constant_fills_with_the_sign() {
    let c = FactCase::new(FactRule::ShrSKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let top = b.k(o.w, 1 << (o.w - 1));
            let neg = b.n2(OpKind::Or, o.a, top);
            let pos = b.k(o.w, low(o.w - 1));
            let pos = b.n2(OpKind::And, o.a, pos);
            let one = b.k(o.w, 1);
            vec![
                b.n2(OpKind::ShrS, neg, one),
                b.n2(OpKind::ShrS, pos, one),
                b.n2(OpKind::ShrS, o.a, one),
            ]
        },
        &|v, outs, o| {
            let top = 1u64 << (o.w - 1);
            assert_eq!(v.one(outs[0]) & top, top);
            assert_eq!(v.zero(outs[1]) & top, top);
            assert_eq!((v.zero(outs[2]) | v.one(outs[2])) & top, 0);
        },
    );
}

#[test]
fn a_shift_by_a_range_of_amounts_has_the_range() {
    let c = FactCase::new(FactRule::ShiftRange).from(2);
    fact_case(
        &c,
        &|b, o| {
            let k = o.w / 2;
            let x = below(b, o.a, o.w, k);
            let amt = below(b, o.b, o.w, 1);
            vec![b.n2(OpKind::Shl, x, amt), b.n2(OpKind::ShrU, o.a, amt)]
        },
        &|v, outs, o| {
            let k = o.w / 2;
            assert_eq!(v.fv(outs[0]).hi, low(k) << 1);
            assert_eq!(v.fv(outs[1]).hi, low(o.w));
            assert_eq!(v.fv(outs[1]).lo, 0);
        },
    );
}

#[test]
fn extract_takes_the_known_bits_of_its_range() {
    let c = FactCase::new(FactRule::ExtractKnown).from(2);
    fact_case(
        &c,
        &|b, o| {
            let hi = b.k(o.w, low(o.w) & !0b11);
            let masked = b.n2(OpKind::And, o.a, hi);
            let x = odd(b, masked, o.w);
            vec![b.extract(x, 0, 1), b.extract(o.a, 0, 1)]
        },
        &|v, outs, _| {
            assert_eq!(v.one(outs[0]), 1);
            assert_eq!(v.zero(outs[1]) | v.one(outs[1]), 0);
        },
    );
}

#[test]
fn concat_places_the_first_operand_on_top() {
    let c = FactCase::new(FactRule::ConcatKnown);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (odd(b, o.a, o.w), even(b, o.b, o.w));
            vec![b.n2(OpKind::Concat, x, y)]
        },
        &|v, outs, o| {
            assert_eq!(v.one(outs[0]) >> o.w & 1, 1);
            assert_eq!(v.zero(outs[0]) & 1, 1);
        },
    );
}

#[test]
fn replicate_copies_the_known_bits() {
    let c = FactCase::new(FactRule::ReplicateKnown);
    fact_case(
        &c,
        &|b, o| {
            let x = odd(b, o.a, o.w);
            vec![b.op(OpSpec::Replicate { a: x, count: 2 })]
        },
        &|v, outs, o| {
            assert_eq!(v.one(outs[0]) & 1, 1);
            assert_eq!(v.one(outs[0]) >> o.w & 1, 1);
        },
    );
}

#[test]
fn zext_adds_known_zeros() {
    let c = FactCase::new(FactRule::ZextKnown);
    fact_case(
        &c,
        &|b, o| vec![b.ext(OpKind::Zext, o.a, o.w + 2)],
        &|v, outs, o| {
            assert_eq!(v.zero(outs[0]) >> o.w, 0b11);
            assert_eq!(v.fv(outs[0]).hi, low(o.w));
        },
    );
}

#[test]
fn sext_adds_the_known_sign() {
    let c = FactCase::new(FactRule::SextKnown);
    fact_case(
        &c,
        &|b, o| {
            let top = b.k(o.w, 1 << (o.w - 1));
            let neg = b.n2(OpKind::Or, o.a, top);
            let pos = b.k(o.w, low(o.w - 1));
            let pos = b.n2(OpKind::And, o.a, pos);
            vec![
                b.ext(OpKind::Sext, neg, o.w + 2),
                b.ext(OpKind::Sext, pos, o.w + 2),
                b.ext(OpKind::Sext, o.a, o.w + 2),
            ]
        },
        &|v, outs, o| {
            assert_eq!(v.one(outs[0]) >> o.w, 0b11);
            assert_eq!(v.zero(outs[1]) >> o.w, 0b11);
            assert_eq!((v.zero(outs[2]) | v.one(outs[2])) >> o.w, 0);
        },
    );
}

#[test]
fn mux_keeps_what_both_arms_know() {
    let c = FactCase::new(FactRule::MuxKnown);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (odd(b, o.a, o.w), odd(b, o.b, o.w));
            let z = even(b, o.b, o.w);
            let one = b.k(1, 1);
            vec![b.mux(o.s, x, y), b.mux(o.s, x, z), b.mux(one, x, z)]
        },
        &|v, outs, _| {
            assert_eq!(v.one(outs[0]) & 1, 1);
            assert_eq!(v.zero(outs[1]) & 1 | v.one(outs[1]) & 1, 0);
            // A constant select is the arm.
            assert_eq!(v.one(outs[2]) & 1, 1);
        },
    );
}

#[test]
fn a_onehot_mux_that_may_not_be_one_hot_is_a_free_value() {
    let c = FactCase::new(FactRule::OnehotFull);
    fact_case(
        &c,
        &|b, o| {
            let (x, y) = (odd(b, o.a, o.w), odd(b, o.b, o.w));
            let sel = b.k(2, 0b10);
            let z = even(b, o.b, o.w);
            vec![
                b.op(OpSpec::OnehotMux {
                    sel: o.t,
                    data: &[x, y],
                }),
                b.op(OpSpec::OnehotMux { sel, data: &[x, z] }),
            ]
        },
        &|v, outs, _| {
            // The free value of a select that is not one-hot: nothing is known.
            assert_eq!(v.one(outs[0]), 0);
            assert_eq!(v.zero(outs[0]), 0);
            // A constant one-hot select is the data value (bit 1 set: the second one, even).
            assert_eq!(v.zero(outs[1]) & 1, 1);
        },
    );
}

// ---- backward rules ----------------------------------------------------------------------------

#[test]
fn add_sub_neg_mul_demand_the_low_bits_of_their_operands() {
    let c = FactCase::new(FactRule::DemandAdd).from(2);
    demand_case(
        &c,
        &|b, o| {
            let k = o.w / 2;
            let mut outs = Vec::new();
            for kind in [OpKind::Add, OpKind::Sub, OpKind::Mul] {
                let r = b.n2(kind, o.a, o.b);
                outs.push(b.extract(r, 0, k));
            }
            let n = b.n1(OpKind::Neg, o.a);
            outs.push(b.extract(n, 0, k));
            outs
        },
        &|v, _, o| {
            let k = o.w / 2;
            assert_eq!(v.dem(o.a), low(k));
            assert_eq!(v.dem(o.b), low(k));
        },
    );
}

#[test]
fn shl_demands_the_low_bits_of_the_value_and_the_whole_amount() {
    let c = FactCase::new(FactRule::DemandShl).from(2);
    demand_case(
        &c,
        &|b, o| {
            let k = o.w / 2;
            let r = b.n2(OpKind::Shl, o.a, o.b);
            vec![b.extract(r, 0, k)]
        },
        &|v, _, o| {
            assert_eq!(v.dem(o.a), low(o.w / 2));
            assert_eq!(v.dem(o.b), low(o.w));
        },
    );
}

#[test]
fn shr_demands_the_bits_from_the_lowest_demanded_one() {
    let c = FactCase::new(FactRule::DemandShr).from(2);
    demand_case(
        &c,
        &|b, o| {
            let r = b.n2(OpKind::ShrU, o.a, o.b);
            let q = b.n2(OpKind::ShrS, o.a, o.b);
            vec![b.extract(r, 1, o.w - 1), b.extract(q, 1, o.w - 1)]
        },
        &|v, _, o| {
            assert_eq!(v.dem(o.a), low(o.w) & !1);
            assert_eq!(v.dem(o.b), low(o.w));
        },
    );
}

#[test]
fn and_and_or_beside_a_constant_skip_the_bits_it_decides() {
    let c = FactCase::new(FactRule::DemandAnd).from(2);
    demand_case(
        &c,
        &|b, o| {
            let m = b.k(o.w, low(o.w / 2));
            let r = b.n2(OpKind::And, o.a, m);
            // Beside a variable nothing is skipped.
            let s = b.n2(OpKind::And, o.b, o.b);
            vec![r, s]
        },
        &|v, _, o| {
            assert_eq!(v.dem(o.a), low(o.w / 2));
            assert_eq!(v.dem(o.b), low(o.w));
        },
    );
    let c = FactCase::new(FactRule::DemandOr).from(2);
    demand_case(
        &c,
        &|b, o| {
            let m = b.k(o.w, low(o.w / 2));
            vec![b.n2(OpKind::Or, o.a, m)]
        },
        &|v, _, o| {
            assert_eq!(v.dem(o.a), low(o.w) & !low(o.w / 2));
        },
    );
}

#[test]
fn extract_shifts_the_demand_by_its_low_bit() {
    let c = FactCase::new(FactRule::DemandExtract).from(2);
    demand_case(&c, &|b, o| vec![b.extract(o.a, 1, o.w - 1)], &|v, _, o| {
        assert_eq!(v.dem(o.a), low(o.w) & !1);
    });
}

#[test]
fn concat_gives_each_operand_its_part() {
    let c = FactCase::new(FactRule::DemandConcat).from(2);
    demand_case(
        &c,
        &|b, o| {
            let r = b.n2(OpKind::Concat, o.a, o.b);
            let k = o.w / 2;
            vec![b.extract(r, k, o.w)]
        },
        &|v, _, o| {
            let k = o.w / 2;
            assert_eq!(v.dem(o.b), low(o.w) & !low(k));
            assert_eq!(v.dem(o.a), low(k));
        },
    );
}

#[test]
fn extensions_demand_the_operand_and_the_sign() {
    let c = FactCase::new(FactRule::DemandExt).from(2);
    demand_case(
        &c,
        &|b, o| {
            let s = b.ext(OpKind::Sext, o.a, o.w + 2);
            let z = b.ext(OpKind::Zext, o.b, o.w + 2);
            // The fill of the sign extension, and the low bits of the zero extension.
            vec![b.extract(s, o.w + 1, 1), b.extract(z, 0, 1)]
        },
        &|v, _, o| {
            assert_eq!(v.dem(o.a), 1 << (o.w - 1));
            assert_eq!(v.dem(o.b), 1);
        },
    );
}

#[test]
fn replicate_demands_every_copy() {
    let c = FactCase::new(FactRule::DemandReplicate).from(2);
    demand_case(
        &c,
        &|b, o| {
            let r = b.op(OpSpec::Replicate { a: o.a, count: 2 });
            vec![b.extract(r, o.w - 1, 2)]
        },
        &|v, _, o| assert_eq!(v.dem(o.a), 1 | 1 << (o.w - 1)),
    );
}

#[test]
fn mux_demands_its_select_and_the_demanded_bits_of_both_arms() {
    let c = FactCase::new(FactRule::DemandMux).from(2);
    demand_case(
        &c,
        &|b, o| {
            let r = b.mux(o.s, o.a, o.b);
            vec![b.extract(r, 0, o.w / 2)]
        },
        &|v, _, o| {
            assert_eq!(v.dem(o.s), 1);
            assert_eq!(v.dem(o.a), low(o.w / 2));
            assert_eq!(v.dem(o.b), low(o.w / 2));
        },
    );
}

#[test]
fn compares_reductions_and_divisions_demand_their_operands_whole() {
    let c = FactCase::new(FactRule::DemandAll).from(2);
    demand_case(
        &c,
        &|b, o| {
            let x = b.cmp(Pred::Ult, o.a, o.b);
            let r = b.n1(OpKind::OrR, o.b);
            let d = b.n2(OpKind::DivU, o.a, o.b);
            vec![x, r, b.extract(d, 0, 1)]
        },
        &|v, _, o| {
            assert_eq!(v.dem(o.a), low(o.w));
            assert_eq!(v.dem(o.b), low(o.w));
        },
    );
}

// ---- what is never known -----------------------------------------------------------------------

fn nothing_known(v: &View, x: ValueId, w: u32) {
    let f = v.fv(x);
    assert_eq!(f.zero[0] | f.one[0], 0, "{x:?}");
    assert_eq!((f.lo, f.hi), (0, low(w)), "{x:?}");
}

#[test]
fn a_undef_is_a_free_value_with_no_facts() {
    let c = FactCase::new(FactRule::UndefFree);
    fact_case(
        &c,
        &|b, o| {
            let d = b.dc(o.w);
            // Two readers share one free value.
            vec![d, b.n2(OpKind::And, d, o.a), b.n2(OpKind::Xor, d, d)]
        },
        &|v, outs, o| {
            nothing_known(v, outs[0], o.w);
            nothing_known(v, outs[1], o.w);
        },
    );
}

#[test]
fn a_register_an_input_and_a_division_by_zero_have_no_facts_and_are_demanded_whole() {
    for w in 1..=4 {
        let (b, o, outs) = module(w, &|b, o| {
            let name = if o.w == 1 {
                "q".to_owned()
            } else {
                format!("q[{}:0]", o.w - 1)
            };
            let q = b.op(OpSpec::Reg {
                name: &name,
                clk: o.s,
                d: o.a,
                en: None,
                reset: None,
            });
            let z = b.k(o.w, 0);
            vec![q, b.n2(OpKind::DivU, o.b, z)]
        })
        .unwrap();
        let v = view(&b.ir, None);
        nothing_known(&v, outs[0], w);
        nothing_known(&v, outs[1], w);
        nothing_known(&v, o.a, w);
        // The register reads `a` whole.
        assert_eq!(v.dem(o.a), low(w));
    }
}

#[test]
fn a_value_on_a_cycle_has_no_facts_and_its_operands_are_demanded_whole() {
    // Two adds that read each other: not in the order, so never visited.
    let kind = [OpKind::Add, OpKind::Add, OpKind::Output];
    let attr = [[0, 0]; 3];
    let width = [4, 4, 4];
    let args = vec![vec![1, 1], vec![0, 0], vec![]];
    let konst = [craft_word::NONE; 3];
    let order: [u32; 0] = [];
    let sinks: [u32; 0] = [];
    let d = craft_word::facts::Dense {
        kind: &kind,
        attr: &attr,
        width: &width,
        args: &args,
        konst: &konst,
        consts: &[],
        order: &order,
        sinks: &sinks,
    };
    let f = Facts::compute(&d, None);
    for n in 0..2 {
        assert!(!f.is_visited(n));
        assert_eq!(f.of(n).zero[0] | f.of(n).one[0], 0);
        assert_eq!(f.demanded(n)[0], 0b1111);
    }
}
