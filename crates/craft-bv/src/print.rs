//! Prints a formula as an SMT-LIB 2 script that [`crate::parse::parse`] and the reference
//! solvers read.
//!
//! A truth value is a bit-vector of 1 bit in the store, so each term is printed as a bit-vector:
//! a comparison as `(ite c #b1 #b0)` and a condition as `(= t #b1)`. Every operator term is a
//! `define-fun` that the terms after it share.

use std::fmt::Write;

use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// The literal of a value.
#[must_use]
pub fn literal(v: &Bv) -> String {
    let w = v.width();
    let (radix, digits) = if w.is_multiple_of(4) {
        ('x', w / 4)
    } else {
        ('b', w)
    };
    let per = if radix == 'x' { 4 } else { 1 };
    let mut s = format!("#{radix}");
    for d in (0..digits).rev() {
        let n = (0..per).fold(0u32, |n, k| n | (u32::from(v.bit(d * per + k)) << k));
        s.push(char::from_digit(n, 16).unwrap_or('0'));
    }
    s
}

const fn name(op: Op) -> &'static str {
    match op {
        Op::Not => "bvnot",
        Op::Neg => "bvneg",
        Op::And => "bvand",
        Op::Or => "bvor",
        Op::Xor => "bvxor",
        Op::Add => "bvadd",
        Op::Sub => "bvsub",
        Op::Mul => "bvmul",
        Op::Udiv => "bvudiv",
        Op::Urem => "bvurem",
        Op::Sdiv => "bvsdiv",
        Op::Srem => "bvsrem",
        Op::Smod => "bvsmod",
        Op::Shl => "bvshl",
        Op::Lshr => "bvlshr",
        Op::Ashr => "bvashr",
        Op::Eq => "=",
        Op::Ult => "bvult",
        Op::Ule => "bvule",
        Op::Slt => "bvslt",
        Op::Sle => "bvsle",
        Op::Concat => "concat",
        Op::Const | Op::Var | Op::Ite | Op::Extract | Op::Sext => "",
    }
}

/// The script: the logic, the `:status` when it is known, the body and the `check-sat`.
#[must_use]
pub fn script(a: &Arena, assertions: &[TermId], status: Option<bool>) -> String {
    let mut s = String::from("(set-logic QF_BV)\n");
    if let Some(sat) = status {
        let _ = writeln!(
            s,
            "(set-info :status {})",
            if sat { "sat" } else { "unsat" }
        );
    }
    s.push_str(&body(a, assertions));
    s.push_str("(check-sat)\n");
    s
}

/// The declarations, the terms that the assertions reach and the assertions: what a solver
/// session takes between `push` and `check-sat`.
#[must_use]
pub fn body(a: &Arena, assertions: &[TermId]) -> String {
    let mut s = String::new();
    for (i, (_, w)) in a.vars().iter().enumerate() {
        let _ = writeln!(s, "(declare-const v{i} (_ BitVec {w}))");
    }
    let of = |t: TermId| match a.node(t).op {
        Op::Var => format!("v{}", a.node(t).args[0]),
        Op::Const => a.value(t).map_or_else(String::new, |v| literal(&v)),
        _ => format!("t{}", t.0),
    };
    for t in a.cone(assertions) {
        let n = a.node(t);
        let x: Vec<String> = n.children().map(of).collect();
        let body = match n.op {
            Op::Const | Op::Var => continue,
            Op::Eq | Op::Ult | Op::Ule | Op::Slt | Op::Sle => {
                format!("(ite ({} {} {}) #b1 #b0)", name(n.op), x[0], x[1])
            }
            Op::Ite => format!("(ite (= {} #b1) {} {})", x[0], x[1], x[2]),
            Op::Extract => format!(
                "((_ extract {} {}) {})",
                n.args[1] + n.width - 1,
                n.args[1],
                x[0]
            ),
            Op::Sext => {
                let by = n.width - a.width(TermId(n.args[0]));
                format!("((_ sign_extend {by}) {})", x[0])
            }
            op => format!("({} {})", name(op), x.join(" ")),
        };
        let _ = writeln!(s, "(define-fun t{} () (_ BitVec {}) {body})", t.0, n.width);
    }
    for &t in assertions {
        let _ = writeln!(s, "(assert (= {} #b1))", of(t));
    }
    s
}

#[cfg(test)]
mod tests {
    use craft_core::rng::{mix, step};

    use super::*;
    use crate::eval::eval;
    use crate::generate::random;
    use crate::parse::parse;

    #[test]
    fn literals_have_the_width() {
        assert_eq!(literal(&Bv::from_u64(8, 0xa5)), "#xa5");
        assert_eq!(literal(&Bv::from_u64(3, 5)), "#b101");
        assert_eq!(literal(&Bv::from_u64(1, 1)), "#b1");
        assert_eq!(literal(&Bv::ones(70)), format!("#b{}", "1".repeat(70)));
    }

    /// The printed formula has the values of the original on random assignments.
    #[test]
    fn a_printed_formula_evaluates_as_the_original() {
        let mut state = mix(7);
        for seed in 0..400u64 {
            let w = [1, 2, 3, 5, 8, 16, 33, 64][(seed % 8) as usize];
            let f = random(seed, w, 3, 4 + (seed % 20) as usize);
            let text = script(
                &f.arena,
                &f.assertions,
                (seed % 3 == 0).then_some(seed % 2 == 0),
            );
            let p = parse(&text).unwrap_or_else(|e| panic!("seed {seed}: {e}\n{text}"));
            assert_eq!(p.status, (seed % 3 == 0).then_some(seed % 2 == 0));
            assert_eq!(p.assertions.len(), f.assertions.len());
            for _ in 0..8 {
                let vars: Vec<Bv> = f
                    .arena
                    .vars()
                    .iter()
                    .map(|&(_, w)| {
                        let limbs = (0..w.div_ceil(64)).map(|_| step(&mut state)).collect();
                        Bv::from_limbs(w, limbs)
                    })
                    .collect();
                assert_eq!(
                    eval(&f.arena, &f.assertions, &vars),
                    eval(&p.arena, &p.assertions, &vars),
                    "seed {seed}\n{text}"
                );
            }
        }
    }

    /// A printer that drops an operator would pass the test above only by luck: each operator
    /// must have a name.
    #[test]
    fn random_formulas_reach_many_operators() {
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0..300 {
            let f = random(seed, 8, 3, 30);
            for t in f.arena.cone(&f.assertions) {
                seen.insert(format!("{:?}", f.arena.node(t).op));
            }
        }
        assert!(seen.len() >= 20, "{seen:?}");
    }
}
