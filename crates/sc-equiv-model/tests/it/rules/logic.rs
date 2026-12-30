//! Per-rule tests of the logic operators, from IEEE 1800-2023 [@ieee1800-2023].
//!
//! Every `check_<rule>` blasts one op with the given rules and compares the result with an
//! oracle on every four-state input of a small width, through `sc_equiv_aig::eval`. The oracles
//! are written from the clauses (the tables as literal data, the other rules as the text of the
//! clause), not from the blaster. The comparison is exact: an x rail that is set where the
//! clause gives a defined value, or clear where it gives x, is an error, and a defined result
//! must have the clause's value.
//!
//! A bit of an operand is one of four codes: `0`, `1`, `x` (value rail 0, x rail 1) and `z`
//! (value rail 1, x rail 1). The rules read z as x, so neither the x rail nor a defined value of
//! a result may depend on the value rail of an x bit.
//!
//! The value rail is checked in every bit, an x bit included: it is the clause on the value
//! rails of the operands alone (`two_valued`), with 0 for a bit that the op makes x itself.
//!
//! The two-valued encoding is checked on the two-valued inputs: where the clause gives x the
//! result must be a free value (both values occur over the free inputs), elsewhere it must be
//! the clause's value for every free input.

#![allow(
    clippy::cast_possible_truncation,
    clippy::trivially_copy_pass_by_ref,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::type_complexity,
    reason = "small exhaustive test harness"
)]

use sc_equiv_model::aig::{AigBuilder, Lit, Trace, eval};
use sc_equiv_model::blast::logic::blast;
use sc_equiv_model::blast::{Encoding, XLit};
use sc_equiv_model::ir::{Base, Bit4, Bits4, Op, SelectForm};
use sc_equiv_model::rules::Rules;

use Bit4::{One, X, Z, Zero};

type Res = Result<(), String>;

// ---- the clause data --------------------------------------------------------------------------

pub(super) fn idx(b: Bit4) -> usize {
    match b {
        Zero => 0,
        One => 1,
        X => 2,
        Z => 3,
    }
}

/// Table 11-11 (bitwise and), rows and columns in the order 0, 1, x, z.
pub(super) const AND_T: [[Bit4; 4]; 4] = [
    [Zero, Zero, Zero, Zero],
    [Zero, One, X, X],
    [Zero, X, X, X],
    [Zero, X, X, X],
];
/// Table 11-12 (bitwise or).
pub(super) const OR_T: [[Bit4; 4]; 4] = [
    [Zero, One, X, X],
    [One, One, One, One],
    [X, One, X, X],
    [X, One, X, X],
];
/// Table 11-13 (bitwise xor).
pub(super) const XOR_T: [[Bit4; 4]; 4] = [
    [Zero, One, X, X],
    [One, Zero, X, X],
    [X, X, X, X],
    [X, X, X, X],
];
/// Table 11-14 (bitwise xnor).
pub(super) const XNOR_T: [[Bit4; 4]; 4] = [
    [One, Zero, X, X],
    [Zero, One, X, X],
    [X, X, X, X],
    [X, X, X, X],
];
/// Table 11-15 (bitwise not).
pub(super) const NOT_T: [Bit4; 4] = [One, Zero, X, X];

pub(super) fn known(b: Bit4) -> Option<bool> {
    match b {
        Zero => Some(false),
        One => Some(true),
        X | Z => None,
    }
}

pub(super) fn from_bool(b: bool) -> Bit4 {
    if b { One } else { Zero }
}

pub(super) fn table(t: &[[Bit4; 4]; 4], a: &[Bit4], b: &[Bit4]) -> Vec<Bit4> {
    a.iter().zip(b).map(|(a, b)| t[idx(*a)][idx(*b)]).collect()
}

/// The reduction of 11.4.9: the bitwise operator applied to the bits in turn.
pub(super) fn reduce(t: &[[Bit4; 4]; 4], a: &[Bit4]) -> Bit4 {
    let first = a[0];
    a[1..].iter().fold(first, |acc, b| t[idx(acc)][idx(*b)])
}

/// The logical value of 11.4.7 / 12.4: 1 when a bit is 1, 0 when all bits are 0, else x.
pub(super) fn truth(a: &[Bit4]) -> Bit4 {
    if a.contains(&One) {
        One
    } else if a.iter().all(|b| *b == Zero) {
        Zero
    } else {
        X
    }
}

/// The value of a defined vector, bit 0 first.
fn number(a: &[Bit4]) -> Option<u64> {
    a.iter()
        .enumerate()
        .try_fold(0u64, |acc, (i, b)| Some(acc | u64::from(known(*b)?) << i))
}

/// 11.4.5: `==` is 0 when a position is defined on both sides and differs, else x when a bit is
/// x or z, else 1.
pub(super) fn eq_ref(a: &[Bit4], b: &[Bit4]) -> Bit4 {
    let mism = a
        .iter()
        .zip(b)
        .any(|(a, b)| matches!((known(*a), known(*b)), (Some(p), Some(q)) if p != q));
    if mism {
        Zero
    } else if a.iter().chain(b).any(|b| known(*b).is_none()) {
        X
    } else {
        One
    }
}

pub(super) fn not1(b: Bit4) -> Bit4 {
    NOT_T[idx(b)]
}

/// 11.4.6: `a ==? pattern` treats x and z of the constant right operand as wildcards. A
/// defined mismatch gives 0; otherwise an x or z bit of the left operand against a non-wildcard
/// bit gives x; else 1.
pub(super) fn wild_eq_ref(a: &[Bit4], pattern: &[Bit4]) -> Bit4 {
    let mut ambiguous = false;
    for (a, b) in a.iter().zip(pattern) {
        let Some(q) = known(*b) else { continue };
        match known(*a) {
            Some(p) if p != q => return Zero,
            Some(_) => {}
            None => ambiguous = true,
        }
    }
    if ambiguous { X } else { One }
}

/// 11.4.10: a shift by an amount with an x or z bit is all x.
pub(super) fn shift_ref(op: &Op, a: &[Bit4], amount: &[Bit4]) -> Vec<Bit4> {
    let Some(n) = number(amount) else {
        return vec![X; a.len()];
    };
    let w = a.len() as u64;
    let fill = if matches!(op, Op::AShr) {
        a[a.len() - 1]
    } else {
        Zero
    };
    (0..w)
        .map(|i| match op {
            Op::Shl => {
                if i >= n {
                    a[(i - n) as usize]
                } else {
                    Zero
                }
            }
            _ => {
                if n < w && i + n < w {
                    a[(i + n) as usize]
                } else {
                    fill
                }
            }
        })
        .collect()
}

/// 11.4.11, Table 11-20 on one bit pair.
fn merge_ref(a: Bit4, b: Bit4) -> Bit4 {
    match (known(a), known(b)) {
        (Some(p), Some(q)) if p == q => a,
        _ => X,
    }
}

/// 11.4.11: a true condition gives the first value, a false one the second, otherwise Table
/// 11-20 per bit.
pub(super) fn cond_ref(sel: &[Bit4], a: &[Bit4], b: &[Bit4]) -> Vec<Bit4> {
    match truth(sel) {
        One => a.to_vec(),
        Zero => b.to_vec(),
        _ => a.iter().zip(b).map(|(a, b)| merge_ref(*a, *b)).collect(),
    }
}

/// 11.5.1: a bit select or part select with an x or z index, or a part outside the value, reads
/// x. The index is unsigned and counts from bit 0.
pub(super) fn dyn_ref(v: &[Bit4], i: &[Bit4], width: u32, base: Base) -> Vec<Bit4> {
    let Some(n) = number(i) else {
        return vec![X; width as usize];
    };
    let n = i128::from(n);
    (0..i128::from(width))
        .map(|k| {
            let p = match base {
                Base::Up => n + k,
                Base::Down => n - i128::from(width - 1) + k,
            };
            usize::try_from(p)
                .ok()
                .and_then(|p| v.get(p))
                .copied()
                .unwrap_or(X)
        })
        .collect()
}

/// The `case` rule. Every unknown bit (x or z) is an unknown 0 or 1 (IEEE 1364.1-2002 5.5):
/// the bits of the selector and the bits of the labels that no wildcard covers each take both
/// values, independently. For each such assignment the item taken is the first whose label
/// matches the selector (a wildcard bit matches both values), else the default. The result
/// merges (Table 11-20 per bit) the values of every item taken for some assignment, and the
/// default if some assignment takes it. So an item whose label an earlier identical defined
/// label repeats is never merged, and a label with an unknown bit can match either value.
pub(super) fn select_ref(
    sel: &[Bit4],
    items: &[(Vec<Bit4>, Vec<Bit4>)],
    wild: &[Vec<bool>],
    default: &[Bit4],
) -> Vec<Bit4> {
    let is_wild = |i: usize, j: usize| wild.get(i).is_some_and(|w| w[j]);
    // The unknown bits: (operand, bit), operand 0 is the selector, i + 1 the label of item i.
    let mut unknown: Vec<(usize, usize)> = Vec::new();
    for (j, b) in sel.iter().enumerate() {
        if known(*b).is_none() {
            unknown.push((0, j));
        }
    }
    for (i, (l, _)) in items.iter().enumerate() {
        for (j, b) in l.iter().enumerate() {
            if !is_wild(i, j) && known(*b).is_none() {
                unknown.push((i + 1, j));
            }
        }
    }
    assert!(
        unknown.len() <= 20,
        "the oracle enumerates {} bits",
        unknown.len()
    );
    let defined =
        |o: &[Bit4]| -> Vec<bool> { o.iter().map(|b| known(*b).unwrap_or(false)).collect() };
    let mut taken_items = vec![false; items.len()];
    let mut default_taken = false;
    for a in 0u64..1 << unknown.len() {
        let mut s = defined(sel);
        let mut labels: Vec<Vec<bool>> = items.iter().map(|(l, _)| defined(l)).collect();
        for (t, (o, j)) in unknown.iter().enumerate() {
            let v = a >> t & 1 == 1;
            if *o == 0 {
                s[*j] = v;
            } else {
                labels[*o - 1][*j] = v;
            }
        }
        let first = labels.iter().enumerate().position(|(i, l)| {
            l.iter()
                .zip(&s)
                .enumerate()
                .all(|(j, (l, v))| is_wild(i, j) || l == v)
        });
        match first {
            Some(i) => taken_items[i] = true,
            None => default_taken = true,
        }
    }
    let mut members: Vec<&[Bit4]> = Vec::new();
    for (i, (_, v)) in items.iter().enumerate() {
        if taken_items[i] {
            members.push(v);
        }
    }
    if default_taken {
        members.push(default);
    }
    (0..default.len())
        .map(|k| {
            members[1..]
                .iter()
                .fold(members[0][k], |acc, m| merge_ref(acc, m[k]))
        })
        .collect()
}

// ---- the harness ------------------------------------------------------------------------------

/// An operand: a varying input of this width, or a fixed constant.
#[derive(Clone)]
enum Opnd {
    Var(u32),
    Fixed(Vec<Bit4>),
}

type Oracle<'a> = &'a dyn Fn(&[Vec<Bit4>]) -> Vec<Bit4>;

struct Case<'a> {
    label: &'a str,
    op: Op,
    opnds: Vec<Opnd>,
    width: u32,
    oracle: Oracle<'a>,
}

/// The operand with only its value rail: `x` is 0 and `z` is 1.
pub(super) fn two_valued(a: &[Bit4]) -> Vec<Bit4> {
    a.iter().map(|b| from_bool(code(*b).0)).collect()
}

pub(super) fn code(b: Bit4) -> (bool, bool) {
    match b {
        Zero => (false, false),
        One => (true, false),
        X => (false, true),
        Z => (true, true),
    }
}

fn run(rules: &Rules, case: &Case<'_>) -> Res {
    let fixed_unknown = case.opnds.iter().any(|o| match o {
        Opnd::Fixed(b) => b.iter().any(|b| known(*b).is_none()),
        Opnd::Var(_) => false,
    });
    run_enc(rules, case, Encoding::Dual, None)?;
    if !fixed_unknown {
        run_enc(rules, case, Encoding::Two, None)?;
    }
    Ok(())
}

fn run_enc(
    rules: &Rules,
    case: &Case<'_>,
    enc: Encoding,
    samples: Option<&[Vec<Vec<Bit4>>]>,
) -> Res {
    let dual = enc == Encoding::Dual;
    let mut aig = AigBuilder::new();
    let mut args: Vec<Vec<XLit>> = Vec::new();
    // (operand, bit, input of the value rail, input of the x rail)
    let mut slots: Vec<(usize, usize, usize, usize)> = Vec::new();
    for (o, opnd) in case.opnds.iter().enumerate() {
        match opnd {
            Opnd::Var(w) => {
                let mut bits = Vec::new();
                for k in 0..*w as usize {
                    let vi = aig.num_inputs();
                    let v = aig.input(format!("o{o}b{k}v"));
                    let (x, xi) = if dual {
                        let xi = aig.num_inputs();
                        (aig.input(format!("o{o}b{k}x")), xi)
                    } else {
                        (Lit::FALSE, usize::MAX)
                    };
                    slots.push((o, k, vi, xi));
                    bits.push(XLit { v, x });
                }
                args.push(bits);
            }
            Opnd::Fixed(b) => args.push(
                b.iter()
                    .map(|b| {
                        let (v, x) = code(*b);
                        XLit {
                            v: if v { Lit::TRUE } else { Lit::FALSE },
                            x: if x { Lit::TRUE } else { Lit::FALSE },
                        }
                    })
                    .collect(),
            ),
        }
    }
    let operand_inputs = aig.num_inputs();
    let refs: Vec<&[XLit]> = args.iter().map(Vec::as_slice).collect();
    let out = blast(&case.op, &refs, case.width, enc, rules, &mut aig)
        .map_err(|e| format!("{} {enc:?}: {e}", case.label))?;
    let total = aig.num_inputs();
    let nfree = total - operand_inputs;
    if nfree > 6 {
        return Err(format!("{}: {nfree} free inputs", case.label));
    }
    let aig = aig.finish().map_err(|e| format!("{}: {e}", case.label))?;
    let states: &[Bit4] = if dual {
        &[Zero, One, X, Z]
    } else {
        &[Zero, One]
    };
    let base = states.len();
    let combos = samples.map_or_else(
        || base.pow(u32::try_from(slots.len()).unwrap_or(31)),
        <[_]>::len,
    );
    let free_n = 1usize << nfree;
    let mut steps = Vec::with_capacity(combos * free_n);
    let mut inputs_of: Vec<Vec<Vec<Bit4>>> = Vec::with_capacity(combos);
    for c in 0..combos {
        let mut ops: Vec<Vec<Bit4>> = case
            .opnds
            .iter()
            .map(|o| match o {
                Opnd::Var(w) => vec![Zero; *w as usize],
                Opnd::Fixed(b) => b.clone(),
            })
            .collect();
        let mut row = vec![false; total];
        let mut rest = c;
        for (o, k, vi, xi) in &slots {
            let s = if let Some(sm) = samples {
                sm[c][*o][*k]
            } else {
                let s = states[rest % base];
                rest /= base;
                s
            };
            ops[*o][*k] = s;
            let (v, x) = code(s);
            row[*vi] = v;
            if dual {
                row[*xi] = x;
            }
        }
        for f in 0..free_n {
            let mut r = row.clone();
            for j in 0..nfree {
                r[operand_inputs + j] = f >> j & 1 == 1;
            }
            steps.push(r);
        }
        inputs_of.push(ops);
    }
    let ev = eval(
        &aig,
        &Trace {
            init: Vec::new(),
            steps,
        },
    );
    for (c, ops) in inputs_of.iter().enumerate() {
        let want = (case.oracle)(ops);
        if want.len() != out.len() {
            return Err(format!(
                "{}: oracle has {} bits, result {}",
                case.label,
                want.len(),
                out.len()
            ));
        }
        // Every bit of the value rail; `TwoState` alone reads the x rail for it.
        let rail: Vec<bool> = if matches!(case.op, Op::TwoState) {
            want.iter().map(|b| *b == One).collect()
        } else {
            let two: Vec<Vec<Bit4>> = ops.iter().map(|o| two_valued(o)).collect();
            (case.oracle)(&two).iter().map(|b| *b == One).collect()
        };
        let show = || {
            ops.iter()
                .map(|o| Bits4::new(o.clone()).to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        for (i, (w, b)) in want.iter().zip(&out).enumerate() {
            let at = |f: usize, l: Lit| ev.value(c * free_n + f, l);
            if dual {
                let x = at(0, b.x);
                match known(*w) {
                    None if !x => {
                        return Err(format!(
                            "{} {enc:?}: inputs {} give bit {i} defined, the clause gives x",
                            case.label,
                            show()
                        ));
                    }
                    Some(_) if x => {
                        return Err(format!(
                            "{} {enc:?}: inputs {} give bit {i} x, the clause gives {}",
                            case.label,
                            show(),
                            w.to_char()
                        ));
                    }
                    Some(p) if at(0, b.v) != p => {
                        return Err(format!(
                            "{} {enc:?}: inputs {} give bit {i} = {}, the clause gives {}",
                            case.label,
                            show(),
                            u8::from(at(0, b.v)),
                            w.to_char()
                        ));
                    }
                    _ if at(0, b.v) != rail[i] => {
                        return Err(format!(
                            "{} {enc:?}: inputs {} give bit {i} the value rail {}, the clause on \
                             the value rails gives {}",
                            case.label,
                            show(),
                            u8::from(at(0, b.v)),
                            u8::from(rail[i])
                        ));
                    }
                    _ => {}
                }
            } else {
                if b.x != Lit::FALSE {
                    return Err(format!("{} {enc:?}: bit {i} has an x rail", case.label));
                }
                let seen: Vec<bool> = (0..free_n).map(|f| at(f, b.v)).collect();
                match known(*w) {
                    Some(p) if seen.iter().any(|s| *s != p) => {
                        return Err(format!(
                            "{} {enc:?}: inputs {} give bit {i} the wrong value, the clause \
                             gives {}",
                            case.label,
                            show(),
                            w.to_char()
                        ));
                    }
                    None if seen.iter().all(|s| *s == seen[0]) => {
                        return Err(format!(
                            "{} {enc:?}: inputs {} give bit {i} a fixed value, the clause gives x \
                             (a free value)",
                            case.label,
                            show()
                        ));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn var(w: u32) -> Opnd {
    Opnd::Var(w)
}

fn fixed(s: &str) -> Opnd {
    Opnd::Fixed(bits(s))
}

/// A literal such as `10x` (most significant bit first) as bits, bit 0 first.
fn bits(s: &str) -> Vec<Bit4> {
    s.chars()
        .rev()
        .map(|c| match c {
            '0' => Zero,
            '1' => One,
            'x' => X,
            _ => Z,
        })
        .collect()
}

fn unary(
    rules: &Rules,
    label: &str,
    op: Op,
    w: u32,
    rw: u32,
    f: &dyn Fn(&[Bit4]) -> Vec<Bit4>,
) -> Res {
    run(
        rules,
        &Case {
            label,
            op,
            opnds: vec![var(w)],
            width: rw,
            oracle: &|o| f(&o[0]),
        },
    )
}

fn binary(
    rules: &Rules,
    label: &str,
    op: Op,
    (wa, wb): (u32, u32),
    rw: u32,
    f: &dyn Fn(&[Bit4], &[Bit4]) -> Vec<Bit4>,
) -> Res {
    run(
        rules,
        &Case {
            label,
            op,
            opnds: vec![var(wa), var(wb)],
            width: rw,
            oracle: &|o| f(&o[0], &o[1]),
        },
    )
}

// ---- constants and free values ----------------------------------------------------------------

/// A constant with 0, 1, x and z bits (z reads as x).
pub fn check_const(rules: &Rules) -> Res {
    let c = bits("zx10");
    run(
        rules,
        &Case {
            label: "const",
            op: Op::Const(Bits4::new(c.clone())),
            opnds: vec![],
            width: 4,
            oracle: &|_| c.clone(),
        },
    )
}

/// A free value is defined (never x) and takes both values, in both encodings.
pub fn check_free(rules: &Rules) -> Res {
    let mut aig = AigBuilder::new();
    let out = blast(&Op::Free, &[], 2, Encoding::Dual, rules, &mut aig)
        .map_err(|e| format!("free: {e}"))?;
    if out.iter().any(|b| b.x != Lit::FALSE || b.v.is_const()) {
        return Err("free: a free bit must be defined and not constant".to_owned());
    }
    if out[0].v == out[1].v || out[0].v == !out[1].v {
        return Err("free: the bits must be independent".to_owned());
    }
    // In the two-valued encoding the same op gives free values too.
    run_enc(
        rules,
        &Case {
            label: "free",
            op: Op::Free,
            opnds: vec![],
            width: 2,
            oracle: &|_| vec![X, X],
        },
        Encoding::Two,
        None,
    )
}

// ---- bitwise (11.4.8, Tables 11-11 to 11-15) --------------------------------------------------

/// `~`, Table 11-15.
pub fn check_not(rules: &Rules) -> Res {
    unary(rules, "not", Op::Not, 3, 3, &|a| {
        a.iter().map(|b| NOT_T[idx(*b)]).collect()
    })
}

/// `&`, Table 11-11.
pub fn check_and(rules: &Rules) -> Res {
    binary(rules, "and", Op::And, (3, 3), 3, &|a, b| {
        table(&AND_T, a, b)
    })
}

/// `|`, Table 11-12.
pub fn check_or(rules: &Rules) -> Res {
    binary(rules, "or", Op::Or, (3, 3), 3, &|a, b| table(&OR_T, a, b))
}

/// `^`, Table 11-13.
pub fn check_xor(rules: &Rules) -> Res {
    binary(rules, "xor", Op::Xor, (3, 3), 3, &|a, b| {
        table(&XOR_T, a, b)
    })
}

/// `~^`, Table 11-14.
pub fn check_xnor(rules: &Rules) -> Res {
    binary(rules, "xnor", Op::Xnor, (3, 3), 3, &|a, b| {
        table(&XNOR_T, a, b)
    })
}

// ---- reductions (11.4.9) ----------------------------------------------------------------------

/// `&a`.
pub fn check_reduction_and(rules: &Rules) -> Res {
    unary(rules, "red_and", Op::RedAnd, 3, 1, &|a| {
        vec![reduce(&AND_T, a)]
    })
}

/// `|a`.
pub fn check_reduction_or(rules: &Rules) -> Res {
    unary(rules, "red_or", Op::RedOr, 3, 1, &|a| {
        vec![reduce(&OR_T, a)]
    })
}

/// `^a`.
pub fn check_reduction_xor(rules: &Rules) -> Res {
    unary(rules, "red_xor", Op::RedXor, 3, 1, &|a| {
        vec![reduce(&XOR_T, a)]
    })
}

/// `~&a`: the inverted reduction and.
pub fn check_reduction_nand(rules: &Rules) -> Res {
    unary(rules, "red_nand", Op::RedNand, 3, 1, &|a| {
        vec![not1(reduce(&AND_T, a))]
    })
}

/// `~|a`.
pub fn check_reduction_nor(rules: &Rules) -> Res {
    unary(rules, "red_nor", Op::RedNor, 3, 1, &|a| {
        vec![not1(reduce(&OR_T, a))]
    })
}

/// `~^a`.
pub fn check_reduction_xnor(rules: &Rules) -> Res {
    unary(rules, "red_xnor", Op::RedXnor, 3, 1, &|a| {
        vec![not1(reduce(&XOR_T, a))]
    })
}

// ---- conversion to a two-state value (6.11.2, 11.5.1) -----------------------------------------

/// Every x or z bit reads 0, the defined bits are kept.
pub fn check_two_state(rules: &Rules) -> Res {
    unary(rules, "two_state", Op::TwoState, 3, 3, &|a| {
        a.iter()
            .map(|b| if known(*b) == Some(true) { One } else { Zero })
            .collect()
    })
}

// ---- logical (11.4.7) -------------------------------------------------------------------------

/// `!a`.
pub fn check_log_not(rules: &Rules) -> Res {
    unary(rules, "log_not", Op::LogNot, 3, 1, &|a| {
        vec![not1(truth(a))]
    })
}

/// `a && b`: 0 when an operand is false, 1 when both are true, else x.
pub fn check_log_and(rules: &Rules) -> Res {
    binary(rules, "log_and", Op::LogAnd, (2, 2), 1, &|a, b| {
        vec![AND_T[idx(truth(a))][idx(truth(b))]]
    })
}

/// `a || b`: 1 when an operand is true, 0 when both are false, else x.
pub fn check_log_or(rules: &Rules) -> Res {
    binary(rules, "log_or", Op::LogOr, (2, 2), 1, &|a, b| {
        vec![OR_T[idx(truth(a))][idx(truth(b))]]
    })
}

// ---- equality (11.4.5, 11.4.6) ----------------------------------------------------------------

/// `a == b`.
pub fn check_eq(rules: &Rules) -> Res {
    binary(rules, "eq", Op::Eq, (3, 3), 1, &|a, b| vec![eq_ref(a, b)])
}

/// `a != b`.
pub fn check_ne(rules: &Rules) -> Res {
    binary(rules, "ne", Op::Ne, (3, 3), 1, &|a, b| {
        vec![not1(eq_ref(a, b))]
    })
}

/// `a === b` is `a == b` (IEEE 1364.1-2002 5.5: a run-time value is never a real x).
pub fn check_case_eq(rules: &Rules) -> Res {
    binary(rules, "case_eq", Op::CaseEq, (3, 3), 1, &|a, b| {
        vec![eq_ref(a, b)]
    })
}

/// `a !== b` is `a != b`.
pub fn check_case_ne(rules: &Rules) -> Res {
    binary(rules, "case_ne", Op::CaseNe, (3, 3), 1, &|a, b| {
        vec![not1(eq_ref(a, b))]
    })
}

const WILD_PATTERNS: [&str; 6] = ["1x0", "zz1", "000", "xxx", "10z", "z0x"];

/// `a ==? pattern` with constant wildcard patterns.
pub fn check_wild_eq(rules: &Rules) -> Res {
    for pat in WILD_PATTERNS {
        let p = bits(pat);
        let pb = p.clone();
        unary(
            rules,
            &format!("wild_eq {pat}"),
            Op::WildEq {
                pattern: Bits4::new(p),
            },
            3,
            1,
            &move |a| vec![wild_eq_ref(a, &pb)],
        )?;
    }
    Ok(())
}

/// `a !=? pattern`.
pub fn check_wild_ne(rules: &Rules) -> Res {
    for pat in WILD_PATTERNS {
        let p = bits(pat);
        let pb = p.clone();
        unary(
            rules,
            &format!("wild_ne {pat}"),
            Op::WildNe {
                pattern: Bits4::new(p),
            },
            3,
            1,
            &move |a| vec![not1(wild_eq_ref(a, &pb))],
        )?;
    }
    Ok(())
}

// ---- shifts (11.4.10) -------------------------------------------------------------------------

fn shifts(rules: &Rules, label: &str, amount: u32, value: u32) -> Res {
    for (name, op) in [("shl", Op::Shl), ("shr", Op::Shr), ("ashr", Op::AShr)] {
        let o = op.clone();
        binary(
            rules,
            &format!("{label} {name}"),
            op,
            (value, amount),
            value,
            &move |a, b| shift_ref(&o, a, b),
        )?;
    }
    Ok(())
}

/// An amount with an x or z bit gives all x, whatever the value.
pub fn check_shift_x_amount(rules: &Rules) -> Res {
    shifts(rules, "x amount", 2, 3)
}

/// Defined amounts, including amounts at and past the width, shift in 0 (the sign for `>>>`).
pub fn check_shift_defined_amount(rules: &Rules) -> Res {
    shifts(rules, "amount", 3, 3)?;
    // A 4-bit value shifted by amounts 0 to 7 reaches the width exactly.
    shifts(rules, "wide value", 3, 4)
}

// ---- structure --------------------------------------------------------------------------------

/// `{a, b}`: the first operand holds the most significant bits.
pub fn check_concat(rules: &Rules) -> Res {
    run(
        rules,
        &Case {
            label: "concat",
            op: Op::Concat,
            opnds: vec![var(2), var(1), var(2)],
            width: 5,
            oracle: &|o| {
                let mut r = o[2].clone();
                r.extend(&o[1]);
                r.extend(&o[0]);
                r
            },
        },
    )
}

/// `{3{a}}`.
pub fn check_repl(rules: &Rules) -> Res {
    unary(rules, "repl", Op::Repl(3), 2, 6, &|a| {
        a.iter().chain(a).chain(a).copied().collect()
    })
}

/// A constant slice `a[2 +: 2]` keeps the x of its bits.
pub fn check_slice(rules: &Rules) -> Res {
    unary(rules, "slice", Op::Slice { lo: 1, width: 2 }, 4, 2, &|a| {
        a[1..3].to_vec()
    })
}

/// Zero and sign extension; a sign bit that is x extends as x.
pub fn check_ext(rules: &Rules) -> Res {
    unary(
        rules,
        "zext",
        Op::Ext {
            signed: false,
            width: 5,
        },
        3,
        5,
        &|a| {
            let mut r = a.to_vec();
            r.extend([Zero; 2]);
            r
        },
    )?;
    unary(
        rules,
        "sext",
        Op::Ext {
            signed: true,
            width: 5,
        },
        3,
        5,
        &|a| {
            let mut r = a.to_vec();
            r.extend([a[2]; 2]);
            r
        },
    )
}

// ---- selects (11.5.1) -------------------------------------------------------------------------

fn dyn_case(rules: &Rules, label: &str, vw: u32, iw: u32, width: u32) -> Res {
    for (name, base) in [("up", Base::Up), ("down", Base::Down)] {
        binary(
            rules,
            &format!("{label} {name}"),
            Op::DynSlice { width, base },
            (vw, iw),
            width,
            &move |v, i| dyn_ref(v, i, width, base),
        )?;
    }
    Ok(())
}

/// An index with an x or z bit reads x, in a bit select and in a part select.
pub fn check_select_x_index(rules: &Rules) -> Res {
    dyn_case(rules, "x index bit", 3, 2, 1)?;
    dyn_case(rules, "x index part", 3, 2, 2)?;
    // Every index value is inside for result bit 0: the x of the result is the x of the index.
    dyn_case(rules, "x index covered", 4, 2, 1)
}

/// A bit select outside the value reads x.
pub fn check_select_out_of_range(rules: &Rules) -> Res {
    dyn_case(rules, "out of range bit", 3, 3, 1)
}

/// A part select that is partly outside the value reads x only in the bits outside
/// (11.5.1); the bits inside read the value.
pub fn check_select_partial_out_of_range(rules: &Rules) -> Res {
    dyn_case(rules, "partial", 4, 3, 3)?;
    dyn_case(rules, "partial wide", 3, 3, 4)
}

// ---- the conditional operator (11.4.11, Table 11-20) ------------------------------------------

fn mux(rules: &Rules, label: &str, form: SelectForm, sw: u32, aw: u32) -> Res {
    run(
        rules,
        &Case {
            label,
            op: Op::Mux { form },
            opnds: vec![var(sw), var(aw), var(aw)],
            width: aw,
            oracle: &|o| cond_ref(&o[0], &o[1], &o[2]),
        },
    )
}

/// `c ? a : b` with a 1-bit condition: an x condition merges the arms bit by bit.
pub fn check_cond_x_condition_merges_arms(rules: &Rules) -> Res {
    mux(rules, "cond", SelectForm::Cond, 1, 2)?;
    // A wider condition is true when a bit is 1, false when all bits are 0, else x.
    mux(rules, "cond wide", SelectForm::Cond, 2, 1)
}

/// An x condition with equal defined arms gives the defined value; with equal x arms, x.
pub fn check_cond_x_condition_equal_arms_defined(rules: &Rules) -> Res {
    for arm in ["10", "x1", "0z"] {
        run(
            rules,
            &Case {
                label: &format!("cond equal arms {arm}"),
                op: Op::Mux {
                    form: SelectForm::Cond,
                },
                opnds: vec![var(1), fixed(arm), fixed(arm)],
                width: 2,
                oracle: &|o| cond_ref(&o[0], &o[1], &o[2]),
            },
        )?;
    }
    Ok(())
}

/// A constant x condition (a parameter set to `1'bx`, a don't care) merges both arms under the
/// refinement rule: equal defined bits stay, every other bit is x. A condition with a 1 bit
/// and an x bit is true, one with only 0 and x bits is x.
pub fn check_cond_constant_x_condition_merges_arms(rules: &Rules) -> Res {
    for form in [SelectForm::If, SelectForm::Cond] {
        for cond in ["x", "0x", "x0", "1x", "xx"] {
            run(
                rules,
                &Case {
                    label: &format!("{form:?} constant condition {cond}"),
                    op: Op::Mux { form },
                    opnds: vec![fixed(cond), var(2), var(2)],
                    width: 2,
                    oracle: &|o| cond_ref(&o[0], &o[1], &o[2]),
                },
            )?;
        }
    }
    Ok(())
}

/// `if (c) a else b` merges like `?:`.
pub fn check_if_form_merges_like_cond(rules: &Rules) -> Res {
    mux(rules, "if", SelectForm::If, 1, 2)
}

/// `unique` merges like `?:`.
pub fn check_unique_form_merges_like_cond(rules: &Rules) -> Res {
    mux(rules, "unique", SelectForm::Unique, 1, 2)
}

/// `priority` merges like `?:`.
pub fn check_priority_form_merges_like_cond(rules: &Rules) -> Res {
    mux(rules, "priority", SelectForm::Priority, 1, 2)
}

// ---- the n-way select -------------------------------------------------------------------------

fn items_of(o: &[Vec<Bit4>], n: usize) -> Vec<(Vec<Bit4>, Vec<Bit4>)> {
    (0..n)
        .map(|i| (o[1 + 2 * i].clone(), o[2 + 2 * i].clone()))
        .collect()
}

fn select_case(rules: &Rules, label: &str, form: SelectForm, opnds: Vec<Opnd>, vw: u32) -> Res {
    select_masked(rules, label, form, Vec::new(), opnds, vw)
}

fn select_masked(
    rules: &Rules,
    label: &str,
    form: SelectForm,
    wild: Vec<Vec<bool>>,
    opnds: Vec<Opnd>,
    vw: u32,
) -> Res {
    let n = (opnds.len() - 2) / 2;
    run(
        rules,
        &Case {
            label,
            op: Op::Select {
                form,
                wild: wild.clone(),
            },
            opnds,
            width: vw,
            oracle: &move |o| select_ref(&o[0], &items_of(o, n), &wild, &o[o.len() - 1]),
        },
    )
}

/// A defined selector takes the first matching item, else the default. Labels and values vary
/// (a label with an x bit is covered by `check_select_x_label_matches_either_value`).
pub fn check_select_defined_selector(rules: &Rules) -> Res {
    select_case(
        rules,
        "select one item",
        SelectForm::Case,
        vec![var(2), var(2), var(1), var(1)],
        1,
    )?;
    select_case(
        rules,
        "select duplicate labels",
        SelectForm::Case,
        vec![var(2), fixed("01"), var(1), fixed("01"), var(1), var(1)],
        1,
    )
}

/// An x bit in the selector merges only the items whose labels can match it (11.5.1 and 12.5
/// matching under x): an item whose label differs from the selector in a defined bit is not
/// merged, and the default is not merged when the labels cover every value of the x bits.
pub fn check_select_x_selector_merges_matching_items(rules: &Rules) -> Res {
    // All four labels of a 2-bit selector: the default is never reachable.
    select_case(
        rules,
        "select complete",
        SelectForm::Case,
        vec![
            var(2),
            fixed("00"),
            var(1),
            fixed("01"),
            var(1),
            fixed("10"),
            var(1),
            fixed("11"),
            var(1),
            var(1),
        ],
        1,
    )?;
    // Items 00 and 11 differ in both bits: an x in one bit can reach only one of them.
    select_case(
        rules,
        "select two of four",
        SelectForm::Case,
        vec![var(2), fixed("00"), var(1), fixed("11"), var(1), var(1)],
        1,
    )
}

/// The default value is merged only if some value of the x bits matches no label.
pub fn check_select_default_reachable_only_if_uncovered(rules: &Rules) -> Res {
    // Labels 00, 01, 10: the default is reachable exactly when the selector can be 11.
    select_case(
        rules,
        "select default uncovered",
        SelectForm::Case,
        vec![
            var(2),
            fixed("00"),
            fixed("1"),
            fixed("01"),
            fixed("1"),
            fixed("10"),
            fixed("1"),
            fixed("0"),
        ],
        1,
    )?;
    // Labels 0x and 1x: an x label bit is an unknown 0 or 1, so either label can match, and
    // the default is reachable as well (each label can miss).
    select_case(
        rules,
        "select x labels",
        SelectForm::Case,
        vec![var(2), fixed("0x"), var(1), fixed("1x"), var(1), var(1)],
        1,
    )?;
    // Wider selector with three labels.
    select_case(
        rules,
        "select 3 bits",
        SelectForm::Case,
        vec![
            var(3),
            fixed("000"),
            fixed("1"),
            fixed("011"),
            fixed("0"),
            fixed("1"),
        ],
        1,
    )
}

/// A label bit that is x at run time is an unknown 0 or 1 (IEEE 1364.1-2002 5.5): the label
/// can match either value of it. `case (1'b1) st_q[0]: a; st_q[1]: b; default: d` with an
/// unreset `st_q` merges a, b and d; with `st_q = 2'b1x` it takes a.
pub fn check_select_x_label_matches_either_value(rules: &Rules) -> Res {
    select_case(
        rules,
        "select one-hot labels",
        SelectForm::Case,
        vec![fixed("1"), var(1), var(1), var(1), var(1), var(1)],
        1,
    )?;
    select_case(
        rules,
        "select x label and x selector",
        SelectForm::Case,
        vec![var(2), var(2), var(1), fixed("01"), var(1), var(1)],
        1,
    )?;
    // An x label after a defined one: 01 takes its value of the cube first.
    select_case(
        rules,
        "select x label after a defined label",
        SelectForm::Case,
        vec![var(2), fixed("01"), var(1), var(2), var(1), var(1)],
        1,
    )?;
    // casez with one computed label: bit 1 is a wildcard, bit 0 may be x.
    select_masked(
        rules,
        "casez single x label",
        SelectForm::Case,
        vec![vec![false, true]],
        vec![var(2), var(2), var(1), var(1)],
        1,
    )?;
    // casez with a computed label: bit 1 of the first label is a wildcard, bit 0 may be x.
    select_masked(
        rules,
        "casez x label",
        SelectForm::Case,
        vec![vec![false, true], vec![false, false]],
        vec![var(2), var(2), var(1), fixed("10"), var(1), var(1)],
        1,
    )
}

/// `unique case` and `priority case` merge like `case`.
pub fn check_select_unique_priority_forms(rules: &Rules) -> Res {
    for (name, form) in [
        ("select unique", SelectForm::Unique),
        ("select priority", SelectForm::Priority),
    ] {
        select_case(
            rules,
            name,
            form,
            vec![var(2), fixed("00"), var(1), fixed("01"), var(1), var(1)],
            1,
        )?;
    }
    Ok(())
}

/// Runs one case in the dual encoding on the given operand assignments (for widths where
/// the enumeration of all inputs is too large).
fn run_samples(rules: &Rules, case: &Case<'_>, samples: &[Vec<Vec<Bit4>>]) -> Res {
    run_enc(rules, case, Encoding::Dual, Some(samples))
}

/// An item whose label an earlier item repeats is shadowed: with an x selector it is never
/// taken, so its value is not merged (`case (s) 01: a; 01: b; default: d` with s = 0x merges
/// a and d only).
pub fn check_select_shadowed_label_not_merged(rules: &Rules) -> Res {
    select_case(
        rules,
        "select shadowed",
        SelectForm::Case,
        vec![var(2), fixed("01"), var(1), fixed("01"), var(1), var(1)],
        1,
    )?;
    // The same with computed labels.
    select_case(
        rules,
        "select shadowed computed",
        SelectForm::Case,
        vec![var(1), var(1), var(1), var(1), var(1), var(1)],
        1,
    )
}

/// A deterministic pseudo-random source for the sampled checks.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bits(&mut self, w: usize) -> Vec<Bit4> {
        (0..w)
            .map(|_| if self.next() & 1 == 1 { One } else { Zero })
            .collect()
    }

    fn pick_positions(&mut self, w: usize, k: usize) -> Vec<usize> {
        let mut p = Vec::new();
        while p.len() < k {
            let j = self.below(w);
            if !p.contains(&j) {
                p.push(j);
            }
        }
        p
    }
}

fn with_bits(base: &[Bit4], at: &[usize], pattern: usize) -> Vec<Bit4> {
    let mut v = base.to_vec();
    for (t, p) in at.iter().enumerate() {
        v[*p] = from_bool(pattern >> t & 1 == 1);
    }
    v
}

fn unknown_at(base: &[Bit4], at: &[usize], rng: &mut Lcg) -> Vec<Bit4> {
    let mut v = base.to_vec();
    for p in at {
        v[*p] = if rng.next() & 1 == 1 { X } else { Z };
    }
    v
}

/// Selectors of 16 and 32 bits, with constant and with computed labels: the result matches the
/// enumeration oracle (the cube of the x bits has at most 2^4 values here). The sampled
/// selectors cover the cases where the labels fill the cube of the x bits exactly, miss one
/// value of it because a label repeats, or miss it by a defined bit.
pub fn check_select_wide_selector(rules: &Rules) -> Res {
    const N: usize = 8;
    for w in [16usize, 32] {
        let mut rng = Lcg(0x5eed_0000 + w as u64);
        // Constant labels: the first three fill three of the four values of the cube of the
        // bits p0 and p1 of B, the fourth repeats the first.
        let base = rng.bits(w);
        let pos = rng.pick_positions(w, 3);
        let mut labels = vec![
            with_bits(&base, &pos[..2], 0),
            with_bits(&base, &pos[..2], 1),
            with_bits(&base, &pos[..2], 2),
            with_bits(&base, &pos[..2], 0),
        ];
        labels.extend((4..N).map(|_| rng.bits(w)));
        let mut opnds = vec![var(w as u32)];
        for l in &labels {
            opnds.push(Opnd::Fixed(l.clone()));
            opnds.push(var(1));
        }
        opnds.push(var(1));
        let mut samples = Vec::new();
        for t in 0..240 {
            let sel = match t % 6 {
                0 => unknown_at(&base, &pos[..2], &mut rng),
                1 => unknown_at(&base, &pos[..1], &mut rng),
                2 => unknown_at(&base, &pos, &mut rng),
                3 => {
                    let l = labels[rng.below(N)].clone();
                    let k = rng.below(5);
                    let at = rng.pick_positions(w, k);
                    unknown_at(&l, &at, &mut rng)
                }
                4 => {
                    // A defined bit misses every label.
                    let mut s = unknown_at(&base, &pos[..2], &mut rng);
                    let q = rng.below(w);
                    if !pos[..2].contains(&q) && known(s[q]).is_some() {
                        s[q] = from_bool(known(s[q]) != Some(true));
                    }
                    s
                }
                _ => rng.bits(w),
            };
            let mut ops = vec![sel];
            for l in &labels {
                ops.push(l.clone());
                ops.push(rng.bits(1));
            }
            ops.push(rng.bits(1));
            samples.push(ops);
        }
        run_samples(
            rules,
            &Case {
                label: &format!("wide constant labels {w}"),
                op: Op::Select {
                    form: SelectForm::Case,
                    wild: vec![],
                },
                opnds,
                width: 1,
                oracle: &|o| select_ref(&o[0], &items_of(o, N), &[], &o[o.len() - 1]),
            },
            &samples,
        )?;
        // Computed labels.
        let mut opnds = vec![var(w as u32)];
        for _ in 0..N {
            opnds.push(var(w as u32));
            opnds.push(var(1));
        }
        opnds.push(var(1));
        let mut samples = Vec::new();
        for t in 0..240 {
            let b = rng.bits(w);
            let k = 1 + rng.below(3);
            let at = rng.pick_positions(w, k);
            let sel = unknown_at(&b, &at, &mut rng);
            let completions = 1usize << k;
            let labels: Vec<Vec<Bit4>> = (0..N)
                .map(|i| match t % 3 {
                    // Every value of the cube, repeated to fill the items.
                    0 => with_bits(&b, &at, i % completions),
                    // Random values of the cube, with repeats.
                    1 => with_bits(&b, &at, rng.below(completions)),
                    _ => rng.bits(w),
                })
                .collect();
            let mut ops = vec![sel];
            for l in labels {
                ops.push(l);
                ops.push(rng.bits(1));
            }
            ops.push(rng.bits(1));
            samples.push(ops);
        }
        run_samples(
            rules,
            &Case {
                label: &format!("wide computed labels {w}"),
                op: Op::Select {
                    form: SelectForm::Case,
                    wild: vec![],
                },
                opnds,
                width: 1,
                oracle: &|o| select_ref(&o[0], &items_of(o, N), &[], &o[o.len() - 1]),
            },
            &samples,
        )?;
    }
    Ok(())
}

// ---- wildcard labels (casez, casex, case inside) ----------------------------------------------

/// A label such as `1??0` (x, z and `?` are wildcards) as its operand bits and its mask. The
/// bits under a wildcard alternate 0 and 1: they are never read, and a blaster that reads them
/// fails.
fn label(text: &str) -> (Opnd, Vec<bool>) {
    let mut garbage = false;
    let mut mask = Vec::new();
    let mut b = Vec::new();
    for c in text.chars().rev() {
        let wild = matches!(c, 'x' | 'z' | '?');
        mask.push(wild);
        b.push(match c {
            '0' => Zero,
            '1' => One,
            _ => {
                garbage = !garbage;
                from_bool(garbage)
            }
        });
    }
    (Opnd::Fixed(b), mask)
}

fn masked(rules: &Rules, name: &str, width: usize, labels: &[&str], vw: u32) -> Res {
    let mut opnds = vec![var(width as u32)];
    let mut wild = Vec::new();
    for l in labels {
        let (o, m) = label(l);
        opnds.push(o);
        opnds.push(var(vw));
        wild.push(m);
    }
    opnds.push(var(vw));
    select_masked(rules, name, SelectForm::Case, wild, opnds, vw)
}

/// `casez`: a defined selector takes the first label that matches, wildcards match both values.
pub fn check_select_masked_first_match(rules: &Rules) -> Res {
    masked(rules, "casez first match", 3, &["1??", "1?0", "00z"], 1)
}

/// An item shadowed by an earlier wildcard label that covers it is never merged for an x
/// selector (`1??` covers `1?0`), and a default that the labels cover is not merged
/// (`0??` and `1??` cover every value).
pub fn check_select_masked_shadow_and_coverage(rules: &Rules) -> Res {
    masked(rules, "casez shadow", 3, &["1??", "1?0"], 1)?;
    masked(rules, "casez complete", 2, &["0?", "1?"], 1)?;
    masked(rules, "casez partial", 3, &["0??", "10?"], 1)?;
    // Overlapping cubes: 1x? and ?x1 together leave 1x0 and 0x0 ... uncovered values.
    masked(rules, "casex overlap", 3, &["11?", "?01", "0?0"], 1)
}

/// Labels that cover every value of the selector: no value of an x selector takes the default either,
/// so its operand is free. With 0, 1 and x in it the result is that of the items alone for every
/// selector, with one x bit and with all, and for every value of the items. The RTL mapping puts there
/// what the text has in a `default` that nothing takes.
pub fn check_select_full_labels_leave_the_default_free(rules: &Rules) -> Res {
    let full: [&[&str]; 7] = [
        // `case`, the last one with a label that an earlier one repeats.
        &["0", "1"],
        &["00", "01", "10", "11"],
        &["00", "01", "01", "10", "11"],
        // `casez` with labels that do not overlap.
        &["00", "01", "1?"],
        // Labels that overlap.
        &["1?", "?1", "00"],
        &["?0", "0?", "11"],
        &["1??", "?1?", "??1", "000"],
    ];
    for labels in full {
        let width = labels[0].len() as u32;
        for default in ["0", "1", "x"] {
            let mut opnds = vec![var(width)];
            let mut wild = Vec::new();
            for l in labels {
                let (o, m) = label(l);
                opnds.extend([o, var(1)]);
                wild.push(m);
            }
            opnds.push(fixed(default));
            if !wild.iter().flatten().any(|w| *w) {
                wild.clear();
            }
            let n = labels.len();
            let of_items = |o: &[Vec<Bit4>]| {
                // What the default holds does not come into it.
                let result = |d: Bit4| select_ref(&o[0], &items_of(o, n), &wild, &[d]);
                let (zero, one) = (result(Zero), result(One));
                assert_eq!(zero, one, "{labels:?} do not cover {:?}", o[0]);
                zero
            };
            run(
                rules,
                &Case {
                    label: &format!("{labels:?} with the default {default}"),
                    op: Op::Select {
                        form: SelectForm::Case,
                        wild: wild.clone(),
                    },
                    opnds,
                    width: 1,
                    oracle: &of_items,
                },
            )?;
        }
    }
    Ok(())
}

/// Selectors of 16 and 32 bits with constant x bits and constant wildcard labels against the
/// enumerating oracle (the cube of the x bits has at most 2^5 values).
pub fn check_select_masked_wide_selector(rules: &Rules) -> Res {
    let mut rng = Lcg(0xa11c_e000);
    for w in [8usize, 16, 32] {
        for round in 0..120 {
            let n = 2 + rng.below(3);
            let labels: Vec<String> = (0..n)
                .map(|_| {
                    (0..w)
                        .map(|_| match rng.below(5) {
                            0 => '0',
                            1 => '1',
                            _ => '?',
                        })
                        .collect()
                })
                .collect();
            // The selector: defined bits, and up to five constant x bits.
            let mut sel: Vec<char> = (0..w)
                .map(|_| if rng.below(2) == 0 { '0' } else { '1' })
                .collect();
            let k = rng.below(6);
            for p in rng.pick_positions(w, k) {
                sel[p] = 'x';
            }
            let sel_text: String = sel.iter().collect();
            let mut opnds = vec![fixed(&sel_text)];
            let mut wild = Vec::new();
            for l in &labels {
                let (o, m) = label(l);
                opnds.push(o);
                opnds.push(var(1));
                wild.push(m);
            }
            opnds.push(var(1));
            let name = format!("masked wide {w} round {round}");
            select_masked(rules, &name, SelectForm::Case, wild, opnds, 1)?;
        }
    }
    Ok(())
}

/// A `casez` decode whose labels do not overlap, on a selector whose x rails vary: every
/// selector bit may be x, and the result matches the enumerating oracle. Exhaustive at 3 bits.
pub fn check_select_masked_disjoint_labels(rules: &Rules) -> Res {
    masked(rules, "casez decode 3", 3, &["1??", "01?", "001"], 1)?;
    masked(
        rules,
        "casez decode complete 3",
        3,
        &["1??", "01?", "00?"],
        1,
    )
}

/// Labels that overlap and together test 14 to 24 bits, on a selector whose every x rail is an
/// input: more than the blaster enumerates, so it counts by the sets of labels. Against the
/// enumerating oracle on samples with at most five x bits, near the labels.
pub fn check_select_masked_overlapping_wide(rules: &Rules) -> Res {
    let mut rng = Lcg(0x0ea1_ab1e);
    for w in [14usize, 22, 24] {
        for round in 0..12 {
            let n = 2 + rng.below(4);
            // Copies of one pattern with some bits a wildcard, so that any two overlap. The first two
            // test every bit between them.
            let base = rng.bits(w);
            let split = 1 + rng.below(3);
            let labels: Vec<String> = (0..n)
                .map(|i| {
                    (0..w)
                        .rev()
                        .map(|j| {
                            let is_even = j.is_multiple_of(2);
                            let tests = match i {
                                0 => is_even || rng.below(split + 1) > 0,
                                1 => !is_even,
                                _ => rng.below(split + 1) > 1,
                            };
                            match (tests, base[j] == One) {
                                (false, _) => '?',
                                (true, true) => '1',
                                (true, false) => '0',
                            }
                        })
                        .collect()
                })
                .collect();
            let mut opnds = vec![var(w as u32)];
            let mut wild = Vec::new();
            let mut fixed_labels = Vec::new();
            for l in &labels {
                let (o, m) = label(l);
                let Opnd::Fixed(b) = &o else { unreachable!() };
                fixed_labels.push(b.clone());
                opnds.push(o);
                opnds.push(var(1));
                wild.push(m);
            }
            opnds.push(var(1));
            let samples: Vec<Vec<Vec<Bit4>>> = (0..200)
                .map(|t| {
                    // The pattern with up to two other bits, and x bits anywhere.
                    let mut sel = base.clone();
                    let flips = rng.below(3);
                    for p in rng.pick_positions(w, flips) {
                        sel[p] = if sel[p] == One { Zero } else { One };
                    }
                    let k = if t % 10 == 0 { 0 } else { 1 + rng.below(5) };
                    let at = rng.pick_positions(w, k);
                    let mut ops = vec![unknown_at(&sel, &at, &mut rng)];
                    for l in &fixed_labels {
                        ops.push(l.clone());
                        ops.push(rng.bits(1));
                    }
                    ops.push(rng.bits(1));
                    ops
                })
                .collect();
            let wild2 = wild.clone();
            run_samples(
                rules,
                &Case {
                    label: &format!("casez overlapping labels {w} round {round}"),
                    op: Op::Select {
                        form: SelectForm::Case,
                        wild,
                    },
                    opnds,
                    width: 1,
                    oracle: &move |o| select_ref(&o[0], &items_of(o, n), &wild2, &o[o.len() - 1]),
                },
                &samples,
            )?;
        }
    }
    Ok(())
}

/// The same at 8, 16 and 32 bits: a priority decode (`1???`, `01??`, ...), two more disjoint
/// labels and a small overlapping group, on a selector whose every x rail is an input. Labels
/// that do not overlap need no enumeration, so the 32 bit select blasts; the samples have at
/// most five x bits so that the oracle can enumerate them.
pub fn check_select_masked_disjoint_wide(rules: &Rules) -> Res {
    let mut rng = Lcg(0xdec0_de00);
    for w in [8usize, 16, 32] {
        // An overlapping pair first: 1?..?1?11 and 1?..?11?1 (both cover 1?..?1111), which the
        // first decode label 1?..? also overlaps: one group that tests five bits.
        let mut labels: Vec<String> = ["1?11", "11?1"]
            .iter()
            .map(|tail| {
                let mut l = String::from("1");
                l.extend((0..w - 5).map(|_| '?'));
                l.push_str(tail);
                l
            })
            .collect();
        // The priority decode over the top bits.
        let n_dec = 6usize;
        labels.extend((0..n_dec).map(|i| {
            (0..w)
                .map(|p| match p.cmp(&i) {
                    std::cmp::Ordering::Less => '0',
                    std::cmp::Ordering::Equal => '1',
                    std::cmp::Ordering::Greater => '?',
                })
                .collect::<String>()
        }));
        // All zero in the top bits, then disjoint low patterns: 0..0 0?01, 0..0 0?10.
        for low in ["0?01", "0?10"] {
            let mut l: String = (0..w - 4).map(|_| '0').collect();
            l.push_str(low);
            labels.push(l);
        }
        let n = labels.len();
        let mut opnds = vec![var(w as u32)];
        let mut wild = Vec::new();
        for l in &labels {
            let (o, m) = label(l);
            opnds.push(o);
            opnds.push(var(1));
            wild.push(m);
        }
        opnds.push(var(1));
        let fixed_labels: Vec<Vec<Bit4>> = opnds[1..]
            .iter()
            .step_by(2)
            .take(n)
            .map(|o| match o {
                Opnd::Fixed(b) => b.clone(),
                Opnd::Var(_) => unreachable!(),
            })
            .collect();
        let mut samples = Vec::new();
        for t in 0..300 {
            // Mostly near the top or the bottom so that labels are hit.
            let mut sel = rng.bits(w);
            let zeros = rng.below(w + 1);
            for b in sel.iter_mut().rev().take(zeros) {
                *b = Zero;
            }
            let k = if t % 10 == 0 { 0 } else { 1 + rng.below(5) };
            let at = if t % 3 == 0 {
                // The x bits among the top bits and the low four bits.
                let mut at = Vec::new();
                while at.len() < k {
                    let p = if rng.below(2) == 0 {
                        w - 1 - rng.below(n_dec + 1)
                    } else {
                        rng.below(4)
                    };
                    if !at.contains(&p) {
                        at.push(p);
                    }
                }
                at
            } else {
                rng.pick_positions(w, k)
            };
            let sel = unknown_at(&sel, &at, &mut rng);
            let mut ops = vec![sel];
            for l in &fixed_labels {
                ops.push(l.clone());
                ops.push(rng.bits(1));
            }
            ops.push(rng.bits(1));
            samples.push(ops);
        }
        let wild2 = wild.clone();
        run_samples(
            rules,
            &Case {
                label: &format!("casez disjoint decode {w}"),
                op: Op::Select {
                    form: SelectForm::Case,
                    wild,
                },
                opnds,
                width: 1,
                oracle: &move |o| select_ref(&o[0], &items_of(o, n), &wild2, &o[o.len() - 1]),
            },
            &samples,
        )?;
    }
    Ok(())
}
