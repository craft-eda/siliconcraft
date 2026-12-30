//! The `check_*` functions of the arithmetic and ordering rules (IEEE 1800-2023 clause 11).
//!
//! The oracle is reference arithmetic on `u128` and `i128` (widths up to 64), written from the
//! clauses and independent of the circuits: arithmetic with an x operand bit is all x
//! (11.4.3), division or modulus by zero is all x (11.4.3), an ordering with an x operand bit
//! is x (11.4.4), signed operators read two's complement (11.8.1). Each check takes the rule
//! set, so a seeded mutation can run it and be seen to fail.
//!
//! A check builds the circuit over free input rails, then evaluates the AIG for every
//! assignment: exhaustive over 0, 1 and x per operand bit up to width 3 (dual), exhaustive
//! two-valued up to width 6 and random at the widths 8 to 64. In the dual encoding the result
//! must have the x rail on in every bit when the oracle says x, and off with the exact value
//! otherwise, for both values of the value rail of an x bit; the value rail of an x result is the
//! operator on the value rails of the operands (a zero divisor there leaves it open). In the
//! two-valued encoding the
//! result must equal the oracle when it is defined, and an x result must be a free input in
//! every bit (it follows the free inputs, so it differs between the two extreme assignments).

#![allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::many_single_char_names,
    reason = "test code: reference arithmetic on small integers; checks take the Copy rule \
              set by reference like the other rule files"
)]

use std::collections::BTreeMap;

use sc_equiv_model::aig::aig::Node;
use sc_equiv_model::aig::{Aig, AigBuilder, Lit};
use sc_equiv_model::blast::arith;
use sc_equiv_model::blast::mul::MulArch;
use sc_equiv_model::blast::{Encoding, XLit};
use sc_equiv_model::ir::Op;
use sc_equiv_model::rules::Rules;

/// A bit: `Some(value)` or `None` for x.
pub type Trit = Option<bool>;

/// A circuit under test with the input literals of its operand rails.
pub struct Circuit {
    aig: Aig,
    vin: Vec<Vec<Lit>>,
    xin: Vec<Vec<Lit>>,
    out: Vec<XLit>,
    free: Vec<u32>,
}

/// The number of operands of an op.
fn nargs(op: &Op) -> usize {
    if matches!(op, Op::Neg) { 1 } else { 2 }
}

/// Whether the op is an ordering (one bit result).
fn is_rel(op: &Op) -> bool {
    matches!(
        op,
        Op::Lt { .. } | Op::Le { .. } | Op::Gt { .. } | Op::Ge { .. }
    )
}

/// Builds the circuit of `op` at operand width `w`.
pub fn build(op: &Op, w: usize, enc: Encoding, rules: &Rules) -> Circuit {
    let mut b = AigBuilder::new();
    let mut vin = Vec::new();
    let mut xin = Vec::new();
    let mut args: Vec<Vec<XLit>> = Vec::new();
    for k in 0..nargs(op) {
        let v: Vec<Lit> = (0..w).map(|i| b.input(format!("a{k}v{i}"))).collect();
        let x: Vec<Lit> = if enc == Encoding::Dual {
            (0..w).map(|i| b.input(format!("a{k}x{i}"))).collect()
        } else {
            vec![Lit::FALSE; w]
        };
        args.push(v.iter().zip(&x).map(|(&v, &x)| XLit { v, x }).collect());
        vin.push(v);
        xin.push(x);
    }
    let slices: Vec<&[XLit]> = args.iter().map(Vec::as_slice).collect();
    let out_w = if is_rel(op) { 1 } else { w };
    let out = arith::blast(
        op,
        &slices,
        u32::try_from(out_w).unwrap(),
        enc,
        rules,
        &mut b,
    )
    .unwrap();
    let aig = b.finish().unwrap();
    let free = aig
        .inputs()
        .filter(|(n, _)| n.starts_with("arith_free"))
        .map(|(_, v)| v)
        .collect();
    Circuit {
        aig,
        vin,
        xin,
        out,
        free,
    }
}

/// Evaluates every variable of the graph under the input values.
fn eval(aig: &Aig, inputs: &BTreeMap<u32, bool>) -> Vec<bool> {
    let mut vals = vec![false; aig.num_vars() as usize + 1];
    let lit = |vals: &[bool], l: Lit| vals[l.var() as usize] ^ l.is_negated();
    for var in 1..=aig.num_vars() {
        vals[var as usize] = match aig.node(var).unwrap() {
            Node::Input(_) => inputs.get(&var).copied().unwrap_or(false),
            Node::And(a, b) => lit(&vals, a) && lit(&vals, b),
            Node::Latch(_) => false,
        };
    }
    vals
}

/// The result rails (value, x) of every output bit.
fn run(
    c: &Circuit,
    ops: &[&[Trit]],
    xval: &[Vec<bool>],
    free: &dyn Fn(usize) -> bool,
) -> Vec<(bool, bool)> {
    let mut m = BTreeMap::new();
    for (k, a) in ops.iter().enumerate() {
        for (i, t) in a.iter().enumerate() {
            m.insert(c.vin[k][i].var(), t.unwrap_or(xval[k][i]));
            if let Some(x) = c.xin[k].get(i) {
                m.insert(x.var(), t.is_none());
            }
        }
    }
    for (i, &v) in c.free.iter().enumerate() {
        m.insert(v, free(i));
    }
    let vals = eval(&c.aig, &m);
    let lit = |l: Lit| vals[l.var() as usize] ^ l.is_negated();
    c.out.iter().map(|b| (lit(b.v), lit(b.x))).collect()
}

fn val(bits: &[Trit]) -> Option<u128> {
    let mut v = 0u128;
    for (i, b) in bits.iter().enumerate() {
        v |= u128::from((*b)?) << i;
    }
    Some(v)
}

/// The two's complement reading of the low `w` bits of `v`.
pub fn sval(v: u128, w: usize) -> i128 {
    if v >> (w - 1) & 1 == 1 {
        v as i128 - (1i128 << w)
    } else {
        v as i128
    }
}

/// The reference result: `None` is x in every bit, else the result bits as a number.
pub fn oracle(op: &Op, w: usize, a: &[Trit], b: &[Trit]) -> Option<u128> {
    let x = val(a)?;
    let y = if b.is_empty() { 0 } else { val(b)? };
    let mask = (1u128 << w) - 1;
    let (sx, sy) = (sval(x, w), sval(y, w));
    Some(match *op {
        Op::Add => x.wrapping_add(y) & mask,
        Op::Sub => x.wrapping_sub(y) & mask,
        Op::Neg => x.wrapping_neg() & mask,
        Op::Mul => x.wrapping_mul(y) & mask,
        Op::Div { signed } => {
            if y == 0 {
                return None;
            }
            if signed {
                (sx / sy) as u128 & mask
            } else {
                x / y
            }
        }
        Op::Mod { signed } => {
            if y == 0 {
                return None;
            }
            if signed {
                (sx % sy) as u128 & mask
            } else {
                x % y
            }
        }
        Op::Lt { signed } => u128::from(if signed { sx < sy } else { x < y }),
        Op::Le { signed } => u128::from(if signed { sx <= sy } else { x <= y }),
        Op::Gt { signed } => u128::from(if signed { sx > sy } else { x > y }),
        Op::Ge { signed } => u128::from(if signed { sx >= sy } else { x >= y }),
        _ => panic!("no oracle for {op:?}"),
    })
}

fn trits(v: u128, w: usize) -> Vec<Trit> {
    (0..w).map(|i| Some(v >> i & 1 == 1)).collect()
}

/// Every vector of `w` bits over 0, 1, x.
fn all_trits(w: usize) -> Vec<Vec<Trit>> {
    let mut out = vec![Vec::new()];
    for _ in 0..w {
        out = out
            .into_iter()
            .flat_map(|p| {
                [Some(false), Some(true), None].map(|t| {
                    let mut q = p.clone();
                    q.push(t);
                    q
                })
            })
            .collect();
    }
    out
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A vector with often special values; with `x`, some vectors have x bits.
    fn vec(&mut self, w: usize, x: bool) -> Vec<Trit> {
        let mask = (1u128 << w) - 1;
        let v = match self.next() % 8 {
            0 => 0,
            1 => mask,
            2 => 1,
            3 => 1u128 << (w - 1),
            _ => (u128::from(self.next()) << 64 | u128::from(self.next())) & mask,
        };
        let mut t = trits(v, w);
        if x && self.next().is_multiple_of(3) {
            for b in &mut t {
                if self.next().is_multiple_of(8) {
                    *b = None;
                }
            }
            let i = (self.next() % w as u64) as usize;
            t[i] = None;
        }
        t
    }
}

fn fmt(t: &[Trit]) -> String {
    t.iter()
        .rev()
        .map(|b| match b {
            Some(true) => '1',
            Some(false) => '0',
            None => 'x',
        })
        .collect()
}

/// Checks one operand pair on the dual circuit, for every value of the value rail of the x
/// bits (all of them up to 6 x bits, else three samples).
fn check_dual_pair(c: &Circuit, op: &Op, w: usize, a: &[Trit], b: &[Trit]) {
    let nx: usize = a.iter().chain(b).filter(|t| t.is_none()).count();
    let samples: Vec<u32> = if nx <= 6 {
        (0..1u32 << nx).collect()
    } else {
        vec![0, u32::MAX, 0x5555_5555]
    };
    let want = oracle(op, w, a, b);
    for s in samples {
        let mut k = 0;
        let mut xv = |ts: &[Trit]| -> Vec<bool> {
            ts.iter()
                .map(|t| {
                    if t.is_none() {
                        k += 1;
                        s >> ((k - 1) % 32) & 1 == 1
                    } else {
                        false
                    }
                })
                .collect()
        };
        let xa = xv(a);
        let xb = xv(b);
        let rail = |a: &[Trit], x: &[bool]| -> Vec<Trit> {
            a.iter().zip(x).map(|(a, x)| a.or(Some(*x))).collect()
        };
        let on_rails = oracle(op, w, &rail(a, &xa), &rail(b, &xb));
        let ops: Vec<&[Trit]> = if nargs(op) == 1 { vec![a] } else { vec![a, b] };
        let got = run(c, &ops, &[xa, xb], &|_| false);
        let ctx = format!("{op:?} w={w} a={} b={} xval={s:#x}", fmt(a), fmt(b));
        match want {
            None => {
                assert!(
                    got.iter().all(|&(_, x)| x),
                    "{ctx}: want every result bit x, got {got:?}"
                );
                for (i, &(v, _)) in got.iter().enumerate() {
                    assert!(
                        on_rails.is_none_or(|n| v == (n >> i & 1 == 1)),
                        "{ctx}: value rail of bit {i}, the operator on the value rails gives \
                         {on_rails:x?}"
                    );
                }
            }
            Some(n) => {
                for (i, &(v, x)) in got.iter().enumerate() {
                    assert!(!x, "{ctx}: bit {i} is x, want defined {n:#x}");
                    assert_eq!(v, n >> i & 1 == 1, "{ctx}: bit {i}, want {n:#x}");
                }
            }
        }
    }
}

/// Checks one defined operand pair on the two-valued circuit.
fn check_two_pair(c: &Circuit, op: &Op, w: usize, a: &[Trit], b: &[Trit]) {
    let ops: Vec<&[Trit]> = if nargs(op) == 1 { vec![a] } else { vec![a, b] };
    let zero = [vec![false; w], vec![false; w]];
    let r0 = run(c, &ops, &zero, &|_| false);
    let r1 = run(c, &ops, &zero, &|_| true);
    let r2 = run(c, &ops, &zero, &|i| i % 2 == 0);
    let ctx = format!("{op:?} w={w} a={} b={}", fmt(a), fmt(b));
    assert!(
        r0.iter().chain(&r1).chain(&r2).all(|&(_, x)| !x),
        "{ctx}: two-valued result carries an x rail"
    );
    match oracle(op, w, a, b) {
        Some(n) => {
            for r in [&r0, &r1, &r2] {
                for (i, &(v, _)) in r.iter().enumerate() {
                    assert_eq!(v, n >> i & 1 == 1, "{ctx}: bit {i}, want {n:#x}");
                }
            }
        }
        None => {
            for (i, (p, q)) in r0.iter().zip(&r1).enumerate() {
                assert!(
                    p.0 != q.0,
                    "{ctx}: bit {i} of an x result does not follow a free input"
                );
            }
        }
    }
}

/// Exhaustive dual check over 0, 1, x up to width 3.
pub fn dual_exhaustive(rules: &Rules, op: &Op) {
    for w in 1..=3 {
        let c = build(op, w, Encoding::Dual, rules);
        let all = all_trits(w);
        for a in &all {
            if nargs(op) == 1 {
                check_dual_pair(&c, op, w, a, &[]);
            } else {
                for b in &all {
                    check_dual_pair(&c, op, w, a, b);
                }
            }
        }
    }
}

/// Exhaustive two-valued check up to width 6.
pub fn two_exhaustive(rules: &Rules, op: &Op) {
    for w in 1..=6 {
        let c = build(op, w, Encoding::Two, rules);
        for x in 0..1u128 << w {
            if nargs(op) == 1 {
                check_two_pair(&c, op, w, &trits(x, w), &[]);
            } else {
                for y in 0..1u128 << w {
                    check_two_pair(&c, op, w, &trits(x, w), &trits(y, w));
                }
            }
        }
    }
}

/// Random check at wider widths, both encodings.
pub fn random_wide(rules: &Rules, op: &Op, seed: u64) {
    let mut rng = Rng(seed);
    for w in [8usize, 16, 32, 64] {
        let cd = build(op, w, Encoding::Dual, rules);
        let ct = build(op, w, Encoding::Two, rules);
        let n = if w <= 16 { 150 } else { 40 };
        for _ in 0..n {
            let a = rng.vec(w, true);
            let b = if nargs(op) == 1 {
                vec![]
            } else {
                rng.vec(w, true)
            };
            check_dual_pair(&cd, op, w, &a, &b);
            let a = rng.vec(w, false);
            let b = if nargs(op) == 1 {
                vec![]
            } else {
                rng.vec(w, false)
            };
            check_two_pair(&ct, op, w, &a, &b);
        }
    }
}

fn check_op(rules: &Rules, op: &Op) {
    dual_exhaustive(rules, op);
    two_exhaustive(rules, op);
    random_wide(rules, op, 0x5eed_0014);
}

pub fn check_add_any_x_all_x_11_4_3(rules: &Rules) {
    check_op(rules, &Op::Add);
}

pub fn check_sub_any_x_all_x_11_4_3(rules: &Rules) {
    check_op(rules, &Op::Sub);
}

pub fn check_neg_any_x_all_x_11_4_3(rules: &Rules) {
    check_op(rules, &Op::Neg);
}

pub fn check_mul_any_x_all_x_11_4_3(rules: &Rules) {
    check_op(rules, &Op::Mul);
}

pub fn check_div_any_x_all_x_11_4_3(rules: &Rules) {
    check_op(rules, &Op::Div { signed: false });
    check_op(rules, &Op::Div { signed: true });
}

pub fn check_mod_any_x_all_x_11_4_3(rules: &Rules) {
    check_op(rules, &Op::Mod { signed: false });
    check_op(rules, &Op::Mod { signed: true });
}

/// A defined zero divisor is all x for `/` and `%`, signed and unsigned, with a defined or an
/// x dividend, at every width from 1 to 8.
pub fn check_div_by_zero_all_x_11_4_3(rules: &Rules) {
    for op in [
        Op::Div { signed: false },
        Op::Div { signed: true },
        Op::Mod { signed: false },
        Op::Mod { signed: true },
    ] {
        for w in 1..=8 {
            for enc in [Encoding::Dual, Encoding::Two] {
                let c = build(&op, w, enc, rules);
                let zero = vec![Some(false); w];
                for av in [0u128, 1, (1 << w) - 1] {
                    let a = trits(av, w);
                    assert_eq!(oracle(&op, w, &a, &zero), None);
                    if enc == Encoding::Dual {
                        check_dual_pair(&c, &op, w, &a, &zero);
                    } else {
                        check_two_pair(&c, &op, w, &a, &zero);
                    }
                }
                if enc == Encoding::Dual {
                    let mut a = trits(1, w);
                    a[0] = None;
                    check_dual_pair(&c, &op, w, &a, &zero);
                }
            }
        }
    }
}

fn rel_ops(signed: bool) -> [Op; 4] {
    [
        Op::Lt { signed },
        Op::Le { signed },
        Op::Gt { signed },
        Op::Ge { signed },
    ]
}

/// `<`, `<=`, `>`, `>=` unsigned: x when any operand bit is x, else the comparison.
pub fn check_relational_unsigned_11_4_4(rules: &Rules) {
    for op in rel_ops(false) {
        check_op(rules, &op);
    }
}

/// The same, signed (11.8.1).
pub fn check_relational_signed_11_4_4(rules: &Rules) {
    for op in rel_ops(true) {
        check_op(rules, &op);
    }
}

/// Signed 8 x 8 multiplication over every two-valued pair, against the `i16` product.
pub fn check_mul_signed_8x8_exhaustive_two_valued(rules: &Rules) {
    let c = build(&Op::Mul, 8, Encoding::Two, rules);
    for x in 0..=255u8 {
        for y in 0..=255u8 {
            let p = i16::from(x as i8) * i16::from(y as i8);
            let got = run(
                &c,
                &[&trits(u128::from(x), 8), &trits(u128::from(y), 8)],
                &[vec![false; 8], vec![false; 8]],
                &|_| false,
            );
            for (i, &(v, _)) in got.iter().enumerate() {
                assert_eq!(v, p >> i & 1 == 1, "{x} * {y} bit {i}");
            }
        }
    }
}

/// Runs a two-valued op on numbers and returns the result number, `None` for x.
fn calc(op: &Op, w: usize, a: u128, b: u128, rules: &Rules) -> Option<u128> {
    let c = build(op, w, Encoding::Dual, rules);
    let (ta, tb) = (trits(a, w), trits(b, w));
    let ops: Vec<&[Trit]> = if nargs(op) == 1 {
        vec![&ta]
    } else {
        vec![&ta, &tb]
    };
    let r = run(&c, &ops, &[vec![false; w], vec![false; w]], &|_| false);
    if r.iter().all(|&(_, x)| x) {
        return None;
    }
    assert!(r.iter().all(|&(_, x)| !x), "mixed x rail");
    Some(
        r.iter()
            .enumerate()
            .fold(0, |n, (i, &(v, _))| n | u128::from(v) << i),
    )
}

/// Literal values from the standard: the signed and unsigned readings differ (11.8.1), `/`
/// truncates toward zero and `%` takes the sign of the first operand (11.4.3 and its table of
/// examples: `-7 / 2 = -3`, `-7 % 2 = -1`, `7 % -2 = 1`).
pub fn check_signed_vs_unsigned_literals_11_8_1(rules: &Rules) {
    let m = |v: i128, w: usize| (v as u128) & ((1 << w) - 1);
    // 4 bit: -1 < 1 signed, 15 > 1 unsigned.
    assert_eq!(
        calc(&Op::Lt { signed: true }, 4, m(-1, 4), 1, rules),
        Some(1)
    );
    assert_eq!(
        calc(&Op::Lt { signed: false }, 4, m(-1, 4), 1, rules),
        Some(0)
    );
    assert_eq!(calc(&Op::Ge { signed: false }, 4, 15, 1, rules), Some(1));
    assert_eq!(calc(&Op::Ge { signed: true }, 4, 8, 7, rules), Some(0));
    assert_eq!(calc(&Op::Le { signed: true }, 4, 8, 8, rules), Some(1));
    assert_eq!(calc(&Op::Gt { signed: true }, 4, 7, 8, rules), Some(1));
    // 4 bit: -7 / 2 = -3, -7 % 2 = -1, 7 % -2 = 1, -7 % -2 = -1, 7 / -2 = -3.
    let (n7, p7, n2, p2) = (m(-7, 4), 7, m(-2, 4), 2);
    assert_eq!(
        calc(&Op::Div { signed: true }, 4, n7, p2, rules),
        Some(m(-3, 4))
    );
    assert_eq!(
        calc(&Op::Mod { signed: true }, 4, n7, p2, rules),
        Some(m(-1, 4))
    );
    assert_eq!(calc(&Op::Mod { signed: true }, 4, p7, n2, rules), Some(1));
    assert_eq!(
        calc(&Op::Mod { signed: true }, 4, n7, n2, rules),
        Some(m(-1, 4))
    );
    assert_eq!(
        calc(&Op::Div { signed: true }, 4, p7, n2, rules),
        Some(m(-3, 4))
    );
    // Unsigned reading of the same bits: 9 / 2 = 4, 9 % 2 = 1.
    assert_eq!(calc(&Op::Div { signed: false }, 4, n7, p2, rules), Some(4));
    assert_eq!(calc(&Op::Mod { signed: false }, 4, n7, p2, rules), Some(1));
    // The most negative value divided by -1 wraps to itself, remainder 0.
    assert_eq!(
        calc(&Op::Div { signed: true }, 4, 8, m(-1, 4), rules),
        Some(8)
    );
    assert_eq!(
        calc(&Op::Mod { signed: true }, 4, 8, m(-1, 4), rules),
        Some(0)
    );
    // Wrap-around of + - * and unary minus at 4 bits.
    assert_eq!(calc(&Op::Add, 4, 9, 9, rules), Some(2));
    assert_eq!(calc(&Op::Sub, 4, 3, 5, rules), Some(14));
    assert_eq!(calc(&Op::Mul, 4, 7, 5, rules), Some(3));
    assert_eq!(calc(&Op::Neg, 4, 8, 0, rules), Some(8));
    assert_eq!(calc(&Op::Neg, 4, 1, 0, rules), Some(15));
    // Division by zero is x.
    assert_eq!(calc(&Op::Div { signed: false }, 4, 5, 0, rules), None);
    assert_eq!(calc(&Op::Mod { signed: true }, 4, 5, 0, rules), None);
}

/// The gate count of every op as a function of the operand width `w`, dual encoding with
/// operands that are never x. Returns the table rows for the report.
pub fn check_gate_counts(rules: &Rules) -> Vec<(String, Vec<(usize, usize)>)> {
    let sq = |w: usize| w * w;
    let rows: Vec<(&str, Op, Box<dyn Fn(usize) -> usize>)> = vec![
        ("add", Op::Add, Box::new(|w| 9 * w - 8)),
        ("sub", Op::Sub, Box::new(|w| 9 * w - 7)),
        ("neg", Op::Neg, Box::new(|w| 4 * w - 5)),
        ("mul", Op::Mul, Box::new(move |w| 5 * sq(w) + 10 - 12 * w)),
        ("lt", Op::Lt { signed: false }, Box::new(|w| 4 * w - 3)),
        ("le", Op::Le { signed: true }, Box::new(|w| 4 * w - 3)),
        ("gt", Op::Gt { signed: false }, Box::new(|w| 4 * w - 3)),
        ("ge", Op::Ge { signed: true }, Box::new(|w| 4 * w - 3)),
        (
            "div",
            Op::Div { signed: false },
            Box::new(move |w| 12 * sq(w) + 1 - 5 * w),
        ),
        (
            "mod",
            Op::Mod { signed: false },
            Box::new(move |w| 12 * sq(w) + 1 - 5 * w),
        ),
        (
            "div_signed",
            Op::Div { signed: true },
            Box::new(move |w| 12 * sq(w) + 16 * w - 24),
        ),
        (
            "mod_signed",
            Op::Mod { signed: true },
            Box::new(move |w| 12 * sq(w) + 16 * w - 27),
        ),
    ];
    let mut table = Vec::new();
    for (name, op, f) in rows {
        let mut line = Vec::new();
        // The formula of `*` is the one of the array; `blast_mul.rs` tests the default.
        let arch = if matches!(op, Op::Mul) {
            rules.with_mul(MulArch::Array)
        } else {
            *rules
        };
        let rules = &arch;
        for w in [2usize, 3, 8, 16, 32] {
            let mut b = AigBuilder::new();
            let args: Vec<Vec<XLit>> = (0..nargs(&op))
                .map(|k| {
                    (0..w)
                        .map(|i| XLit::defined(b.input(format!("a{k}{i}"))))
                        .collect()
                })
                .collect();
            let sl: Vec<&[XLit]> = args.iter().map(Vec::as_slice).collect();
            let ow = if is_rel(&op) { 1 } else { w };
            arith::blast(
                &op,
                &sl,
                u32::try_from(ow).unwrap(),
                Encoding::Dual,
                rules,
                &mut b,
            )
            .unwrap();
            let n = b.finish().unwrap().num_ands();
            assert_eq!(n, f(w), "{name} at width {w}");
            line.push((w, n));
        }
        table.push((name.to_string(), line));
    }
    table
}

/// The two-valued cost of a division or modulus by an unknown divisor: 3 gates and 1 free
/// input per result bit on top of the dual circuit (the x literal is shared, the mux is per
/// bit). Also the shared divider: `a / b` and `a % b` on the same operands cost one divider,
/// `12w^2 - 4w` unsigned and `12w^2 + 24w - 33` signed in one builder.
pub fn check_division_costs(rules: &Rules) {
    let build = |ops: &[Op], w: usize, enc: Encoding| -> (usize, usize) {
        let mut b = AigBuilder::new();
        let a: Vec<XLit> = (0..w)
            .map(|i| XLit::defined(b.input(format!("a{i}"))))
            .collect();
        let d: Vec<XLit> = (0..w)
            .map(|i| XLit::defined(b.input(format!("b{i}"))))
            .collect();
        let before = b.num_inputs();
        let mut cache = arith::DivCache::default();
        let mut outs = Vec::new();
        for op in ops {
            let r = arith::blast_shared(
                op,
                &[&a, &d],
                u32::try_from(w).unwrap(),
                enc,
                rules,
                &mut cache,
                &mut b,
            )
            .unwrap();
            outs.extend(r.iter().map(|x| x.v));
        }
        let free = b.num_inputs() - before;
        for (i, o) in outs.into_iter().enumerate() {
            b.output(format!("o{i}"), o);
        }
        (b.finish().unwrap().num_ands(), free)
    };
    for w in [2usize, 3, 8, 16] {
        let sq = w * w;
        for (signed, single, pair) in [
            (false, 12 * sq + 1 - 5 * w, 12 * sq - 4 * w),
            (true, 12 * sq + 16 * w - 24, 12 * sq + 24 * w - 33),
        ] {
            let div = Op::Div { signed };
            let md = Op::Mod { signed };
            let (dual, none) = build(std::slice::from_ref(&div), w, Encoding::Dual);
            assert_eq!((dual, none), (single, 0), "dual {div:?} at width {w}");
            for op in [&div, &md] {
                let (d2, _) = build(std::slice::from_ref(op), w, Encoding::Dual);
                let (two, free) = build(std::slice::from_ref(op), w, Encoding::Two);
                assert_eq!(free, w, "{op:?} free inputs at width {w}");
                assert_eq!(two, d2 + 3 * w, "{op:?} two-valued gates at width {w}");
            }
            let (shared, _) = build(&[div, md], w, Encoding::Dual);
            assert!(shared >= pair, "shared pair below the formula at width {w}");
            assert_eq!(shared, pair, "shared divider at width {w}, signed {signed}");
        }
    }
}
