//! The search: the inverse and consistent values of each operator against all operands, and the
//! engine.

use craft_bv::Bv;
use craft_bv::Op;
use craft_bv::eval::apply;
use craft_bv::sls::ops::{consistent, inverse};
use craft_bv::sls::rng::Rng;

const DRAWS: u64 = 6;

/// All operand values of the widths `ws`, as one code: operand `i` at its offset.
fn split(ws: &[u32], code: u64) -> Vec<Bv> {
    let mut at = 0;
    ws.iter()
        .map(|&w| {
            let v = Bv::from_u64(w, code >> at);
            at += w;
            v
        })
        .collect()
}

/// For every operand position, every value of the other operands and every target: `inverse` is
/// `Some` exactly when a value of the operand gives the target, and the value does. `consistent`
/// gives a value for which some other operands give the target.
fn check(op: Op, lo: u32, ws: &[u32], rw: u32) {
    let total: u32 = ws.iter().sum();
    let mut rng = Rng::new(u64::from(total) * 977 + op as u64);
    for pos in 0..ws.len() {
        for t in 0..1u64 << rw {
            let t = Bv::from_u64(rw, t);
            let gives = |vals: &[Bv], x: &Bv| {
                let mut v: Vec<&Bv> = vals.iter().collect();
                v[pos] = x;
                apply(op, rw, lo, &v) == t
            };
            let all_x: Vec<Bv> = (0..1u64 << ws[pos])
                .map(|v| Bv::from_u64(ws[pos], v))
                .collect();
            let mut consistent_set = vec![false; all_x.len()];
            for code in 0..1u64 << total {
                let vals = split(ws, code);
                for (i, x) in all_x.iter().enumerate() {
                    consistent_set[i] |= gives(&vals, x);
                }
            }
            for code in 0..1u64 << total {
                let vals = split(ws, code);
                let refs: Vec<&Bv> = vals.iter().collect();
                let exists = all_x.iter().any(|x| gives(&vals, x));
                for _ in 0..DRAWS {
                    let r = inverse(op, lo, pos, &t, &refs, &mut rng);
                    let what =
                        format!("{op:?} lo {lo} widths {ws:?} pos {pos} t {t} operands {vals:?}");
                    assert_eq!(r.is_some(), exists, "invertible: {what}");
                    if let Some(x) = r {
                        assert_eq!(x.width(), ws[pos], "{what}");
                        assert!(gives(&vals, &x), "inverse {x}: {what}");
                    }
                }
            }
            // The consistent value does not depend on the other operands except for the
            // choice of an ite branch and the bits an extract keeps.
            for code in 0..1u64 << total {
                let vals = split(ws, code);
                let refs: Vec<&Bv> = vals.iter().collect();
                for _ in 0..DRAWS {
                    let x = consistent(op, lo, pos, &t, &refs, &mut rng);
                    let i = (0..all_x.len()).find(|&i| all_x[i] == x).unwrap();
                    assert!(
                        consistent_set[i],
                        "{op:?} widths {ws:?} pos {pos} t {t}: consistent {x}"
                    );
                }
            }
        }
    }
}

#[test]
fn binary_operators_have_exact_inverse_and_consistent_values() {
    for op in [
        Op::And,
        Op::Xor,
        Op::Add,
        Op::Mul,
        Op::Udiv,
        Op::Urem,
        Op::Shl,
        Op::Lshr,
        Op::Ashr,
    ] {
        for w in 1..=4 {
            check(op, 0, &[w, w], w);
        }
    }
    for op in [Op::Eq, Op::Ult, Op::Slt] {
        for w in 1..=4 {
            check(op, 0, &[w, w], 1);
        }
    }
}

#[test]
fn not_concat_extract_and_ite_have_exact_inverse_and_consistent_values() {
    for w in 1..=4 {
        check(Op::Not, 0, &[w], w);
    }
    for a in 1..=3 {
        for b in 1..=3 {
            check(Op::Concat, 0, &[a, b], a + b);
        }
    }
    for w in 1..=5 {
        for lo in 0..w {
            for hi in lo..w {
                check(Op::Extract, lo, &[w], hi - lo + 1);
            }
        }
    }
    for w in 1..=3 {
        check(Op::Ite, 0, &[1, w, w], w);
    }
}

mod engine {
    const BOUND: usize = 1150;

    use craft_bv::eval::apply;
    use craft_bv::eval::eval;
    use craft_bv::generate::random;
    use craft_bv::parse::parse;
    use craft_bv::simplify::simplify;
    use craft_bv::sls::rng::Rng;
    use craft_bv::sls::{Limits, search};
    use craft_bv::{Arena, Bv, Op, TermId};

    /// Runs the search on the rewritten assertions and evaluates what it finds on the assertions
    /// as they were.
    fn run(a: &Arena, assertions: &[TermId], limits: Limits, seed: u64) -> Option<Vec<Bv>> {
        let s = simplify(a, assertions);
        let mut v = search(&s.arena, &s.assertions, limits, seed)?;
        s.complete(&mut v);
        assert!(
            eval(a, assertions, &v).iter().all(Bv::is_one),
            "the values do not satisfy the formula"
        );
        Some(v)
    }

    fn text(t: &str) -> Option<Vec<Bv>> {
        let s = parse(&format!("(set-logic QF_BV){t}(check-sat)")).unwrap();
        run(
            &s.arena,
            &s.assertions,
            Limits {
                props: 5000,
                updates: 500_000,
            },
            1,
        )
    }

    #[test]
    fn a_linear_equation_is_solved() {
        let v = text(
            "(declare-const x (_ BitVec 32))(assert (= (bvadd (bvmul x #x00000007) #x0000002a) #x12345678))",
        )
        .unwrap();
        assert_eq!(
            v[0].mul(&Bv::from_u64(32, 7)).add(&Bv::from_u64(32, 42)),
            Bv::from_u64(32, 0x1234_5678)
        );
    }

    #[test]
    fn wide_values_are_solved() {
        let v = text(
            "(declare-const x (_ BitVec 100))(declare-const y (_ BitVec 100))\
             (assert (= (bvmul x y) (_ bv1234567890123456789012345 100)))\
             (assert (bvult (_ bv1000 100) x))(assert (bvult (_ bv1000 100) y))",
        );
        assert!(v.is_some());
    }

    #[test]
    fn a_false_formula_is_not_answered() {
        assert!(
            text("(declare-const x (_ BitVec 8))(assert (bvult x #x05))(assert (bvult #x09 x))")
                .is_none()
        );
    }

    #[test]
    fn the_same_seed_gives_the_same_values() {
        let s = parse(
            "(set-logic QF_BV)(declare-const x (_ BitVec 16))(declare-const y (_ BitVec 16))\
             (assert (= (bvmul x y) #x1234))(assert (bvult #x0100 x))(check-sat)",
        )
        .unwrap();
        let l = Limits {
            props: 5000,
            updates: 500_000,
        };
        let (a, b) = (
            run(&s.arena, &s.assertions, l, 7),
            run(&s.arena, &s.assertions, l, 7),
        );
        assert!(a.is_some() && a == b);
        assert_ne!(a, run(&s.arena, &s.assertions, l, 8));
    }

    #[test]
    fn the_limit_on_steps_stops_the_search() {
        let s = parse(
            "(set-logic QF_BV)(declare-const x (_ BitVec 16))(declare-const y (_ BitVec 16))\
             (assert (= (bvmul x y) #x1234))(assert (bvult #x0100 x))(check-sat)",
        )
        .unwrap();
        let l = Limits {
            props: 1,
            updates: u64::MAX,
        };
        assert!(run(&s.arena, &s.assertions, l, 7).is_none());
    }

    /// Random formulas of 4 to 32 bits, each true at a random assignment: the search alone
    /// finds a model for most of them within a few steps. A wrong inverse value lowers the count.
    #[test]
    fn random_satisfiable_formulas_are_solved() {
        let limits = Limits {
            props: 300,
            updates: 30_000,
        };
        let (mut solved, mut total) = (0, 0);
        for seed in 0..1200 {
            let w = [4, 8, 16, 32][(seed % 4) as usize];
            let mut f = random(seed, w, 3, 6 + (seed % 10) as usize);
            let mut rng = Rng::new(seed);
            let vars: Vec<Bv> = f.arena.vars().iter().map(|v| rng.bv(v.1)).collect();
            let at = eval(&f.arena, &f.assertions, &vars);
            for (t, v) in f.assertions.iter_mut().zip(at) {
                if v.is_zero() {
                    *t = f.arena.mk_not(*t);
                }
            }
            total += 1;
            solved += usize::from(run(&f.arena, &f.assertions, limits, seed).is_some());
        }
        assert!(solved >= BOUND, "{solved} of {total}");
    }

    /// One operator against a value that only an inverse value reaches: `x op y = c`, `x op a = c`
    /// and `a op x = c` at 32 bits, with `c` the result at a random assignment. A guess hits it with
    /// probability 2^-32 or less, so a wrong inverse value shows as unsolved formulas.
    #[test]
    fn each_operator_reaches_its_targets() {
        let limits = Limits {
            props: 24,
            updates: 2_000,
        };
        let ops = [
            Op::And,
            Op::Xor,
            Op::Add,
            Op::Mul,
            Op::Udiv,
            Op::Urem,
            Op::Shl,
            Op::Lshr,
            Op::Ashr,
        ];
        let mut rng = Rng::new(42);
        let mut failed = Vec::new();
        for op in ops {
            let (mut solved, mut total) = (0, 0);
            for shape in 0..3 {
                for _ in 0..30 {
                    let w = 32;
                    let mut a = Arena::default();
                    let (x, y) = (a.var("x", w), a.var("y", w));
                    let (vx, vy) = (rng.bv(w), rng.bv(w));
                    // Shift amounts below the width, and divisors that are not 0.
                    let vy = if matches!(op, Op::Shl | Op::Lshr | Op::Ashr) {
                        Bv::from_u64(w, rng.below(32))
                    } else {
                        vy
                    };
                    let k = a.constant(&vy);
                    let (l, r) = match shape {
                        0 => (x, y),
                        1 => (x, k),
                        _ => (k, x),
                    };
                    let (vl, vr) = if shape == 2 { (&vy, &vx) } else { (&vx, &vy) };
                    let c = a.constant(&apply(op, w, 0, &[vl, vr]));
                    let t = a.intern(op, w, [l.0, r.0, 0]);
                    let root = a.intern(Op::Eq, 1, [t.0, c.0, 0]);
                    total += 1;
                    if let Some(v) = search(&a, &[root], limits, rng.below(1 << 20)) {
                        assert!(eval(&a, &[root], &v)[0].is_one());
                        solved += 1;
                    }
                }
            }
            if solved * 10 < total * 9 {
                failed.push(format!("{op:?} {solved} of {total}"));
            }
        }
        assert!(failed.is_empty(), "{failed:?}");
    }
}
