//! The polynomial normal form: every rewrite against all values of small widths.

use craft_bv::eval::eval;
use craft_bv::normalize::Normalizer;
use craft_bv::{Answer, Arena, Bv, Op, TermId, solve};
use craft_core::rng::{mix, step};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};

/// A random term of sums, products, complements, shifts and a few atoms, built without the
/// rewriter so the shapes stay as drawn.
struct Gen {
    state: u64,
    w: u32,
    leaves: Vec<TermId>,
}

impl Gen {
    fn pick(&mut self, n: usize) -> usize {
        (step(&mut self.state) % n as u64) as usize
    }

    fn term(&mut self, a: &mut Arena, depth: u32) -> TermId {
        if depth == 0 || self.pick(5) == 0 {
            let i = self.pick(self.leaves.len());
            return self.leaves[i];
        }
        let x = self.term(a, depth - 1);
        match self.pick(9) {
            0 | 1 => {
                let y = self.term(a, depth - 1);
                a.intern(Op::Add, self.w, [x.0, y.0, 0])
            }
            2 | 3 => {
                let y = self.term(a, depth - 1);
                a.intern(Op::Mul, self.w, [x.0, y.0, 0])
            }
            4 => {
                let y = self.term(a, depth - 1);
                a.mk(Op::Sub, self.w, 0, &[x, y])
            }
            5 => a.intern(Op::Not, self.w, [x.0, 0, 0]),
            6 => a.intern(Op::Neg, self.w, [x.0, 0, 0]),
            7 => {
                let k = a.small(self.w, self.pick(self.w as usize) as u64);
                a.mk(Op::Shl, self.w, 0, &[x, k])
            }
            _ => {
                let y = self.term(a, depth - 1);
                a.intern(Op::And, self.w, [x.0, y.0, 0])
            }
        }
    }
}

fn setup(seed: u64) -> (Arena, Gen) {
    let mut s = mix(seed);
    let w = 1 + (step(&mut s) % 4) as u32;
    let mut a = Arena::default();
    let mut leaves: Vec<TermId> = (0..3).map(|i| a.var(&format!("v{i}"), w)).collect();
    for c in [0, 1, (1u64 << w) - 1, 3 % (1 << w)] {
        leaves.push(a.small(w, c));
    }
    (
        a,
        Gen {
            state: s,
            w,
            leaves,
        },
    )
}

/// Calls `f` with every assignment of the three variables.
fn assignments(a: &Arena, mut f: impl FnMut(&[Bv])) {
    let widths: Vec<u32> = a.vars().iter().map(|v| v.1).collect();
    let total: u32 = widths.iter().sum();
    for mut n in 0..1u64 << total {
        let vars: Vec<Bv> = widths
            .iter()
            .map(|&w| {
                let v = Bv::from_u64(w, n);
                n >>= w;
                v
            })
            .collect();
        f(&vars);
    }
}

#[test]
fn polynomial_of_a_term_has_its_value() {
    let mut changed = 0;
    for seed in 0..1500 {
        let (mut a, mut g) = setup(seed);
        let t = g.term(&mut a, 4);
        let mut n = Normalizer::default();
        let r = n.rewrite(&mut a, t);
        changed += usize::from(r != t);
        assignments(&a, |v| {
            assert_eq!(eval(&a, &[t], v), eval(&a, &[r], v), "seed {seed}");
        });
    }
    assert!(changed > 300, "{changed} terms changed");
}

#[test]
fn equality_keeps_its_value() {
    let (mut yes, mut no, mut moved) = (0, 0, 0);
    for seed in 0..3000 {
        let (mut a, mut g) = setup(seed);
        // Two sums that share a summand, or a product and a sum of products.
        let (p, q, r) = (g.term(&mut a, 3), g.term(&mut a, 3), g.term(&mut a, 3));
        let w = g.w;
        let (x, y) = match seed % 3 {
            0 => (
                a.intern(Op::Add, w, [p.0, q.0, 0]),
                a.intern(Op::Add, w, [p.0, r.0, 0]),
            ),
            1 => {
                let s = a.intern(Op::Add, w, [q.0, r.0, 0]);
                let (m1, m2) = (
                    a.intern(Op::Mul, w, [p.0, q.0, 0]),
                    a.intern(Op::Mul, w, [p.0, r.0, 0]),
                );
                (
                    a.intern(Op::Mul, w, [p.0, s.0, 0]),
                    a.intern(Op::Add, w, [m1.0, m2.0, 0]),
                )
            }
            _ => (g.term(&mut a, 4), g.term(&mut a, 4)),
        };
        let e = a.intern(Op::Eq, 1, [x.0, y.0, 0]);
        let mut n = Normalizer::default();
        let Some(f) = n.eq(&mut a, x, y) else {
            continue;
        };
        moved += 1;
        assignments(&a, |v| {
            let (want, got) = (eval(&a, &[e], v).remove(0), eval(&a, &[f], v).remove(0));
            assert_eq!(want, got, "seed {seed}");
            if want.is_one() { yes += 1 } else { no += 1 }
        });
    }
    assert!(moved > 500 && yes > 1000 && no > 1000, "{moved} {yes} {no}");
}

#[test]
fn solved_variable_satisfies_the_equation() {
    let mut solved = 0;
    for seed in 0..4000 {
        let (mut a, mut g) = setup(seed);
        let (x, y) = (g.term(&mut a, 3), g.term(&mut a, 3));
        let mut n = Normalizer::default();
        let Some((v, t)) = n.solve(&mut a, x, y) else {
            continue;
        };
        // A term that uses the variable again is a cyclic definition, which the rewriter drops.
        if a.cone(&[t]).contains(&v) {
            continue;
        }
        solved += 1;
        let e = a.intern(Op::Eq, 1, [x.0, y.0, 0]);
        let k = a.node(v).args[0] as usize;
        assignments(&a, |vars| {
            let mut vars = vars.to_vec();
            vars[k] = eval(&a, &[t], &vars).remove(0);
            assert!(eval(&a, &[e], &vars)[0].is_one(), "seed {seed}");
        });
    }
    assert!(solved > 200, "{solved} solved");
}

fn unsat_by_rewriting(w: u32, build: impl FnOnce(&mut Arena, [TermId; 3]) -> (TermId, TermId)) {
    let mut a = Arena::default();
    let v = [a.var("a", w), a.var("b", w), a.var("c", w)];
    let (x, y) = build(&mut a, v);
    let e = a.mk_eq(x, y);
    let ne = a.mk_not(e);
    let r = solve(
        &a,
        &[ne],
        &mut BatSolver::new(),
        Budget::UNLIMITED,
        &Job::default(),
    )
    .unwrap();
    assert_eq!(r.answer, Answer::Unsat { by_rewriting: true });
}

#[test]
fn identities_of_the_ring_are_decided_by_rewriting() {
    for w in [8, 128] {
        // a * (b + c) = a * b + a * c
        unsat_by_rewriting(w, |a, [x, y, z]| {
            let s = a.mk_add(y, z);
            let (l, m, n) = (a.mk_mul(x, s), a.mk_mul(x, y), a.mk_mul(x, z));
            (l, a.mk_add(m, n))
        });
        // (a + b)^2 = a^2 + b * (b + 2 a)
        unsat_by_rewriting(w, |a, [x, y, _]| {
            let s = a.mk_add(x, y);
            let l = a.mk_mul(s, s);
            let t = a.mk_add(x, x);
            let t = a.mk_add(y, t);
            let (p, q) = (a.mk_mul(x, x), a.mk_mul(y, t));
            (l, a.mk_add(p, q))
        });
        // (a * b) * c = c * (b * a)
        unsat_by_rewriting(w, |a, [x, y, z]| {
            let (p, q) = (a.mk_mul(x, y), a.mk_mul(y, x));
            (a.mk_mul(p, z), a.mk_mul(z, q))
        });
        // a - b = -(b - a)
        unsat_by_rewriting(w, |a, [x, y, _]| {
            let (p, q) = (a.mk(Op::Sub, w, 0, &[x, y]), a.mk(Op::Sub, w, 0, &[y, x]));
            (p, a.mk_neg(q))
        });
    }
}

/// A disequality with a variable that no other assertion uses is satisfied by choosing it; with
/// another use it constrains the variable, and the answer must stay that of all assignments.
#[test]
fn disequality_with_a_linear_variable_keeps_the_answer() {
    let (mut sat, mut unsat) = (0, 0);
    for seed in 0..4000 {
        let (mut a, mut g) = setup(seed);
        let w = g.w;
        let (p, q) = (g.term(&mut a, 2), g.term(&mut a, 3));
        let x = a.intern(Op::Add, w, [g.leaves[0].0, p.0, 0]);
        let e = a.intern(Op::Eq, 1, [x.0, q.0, 0]);
        let mut roots = vec![a.intern(Op::Not, 1, [e.0, 0, 0])];
        for _ in 0..seed % 3 {
            let (u, v) = (g.term(&mut a, 2), g.term(&mut a, 2));
            let c = [Op::Eq, Op::Ult, Op::Slt][g.pick(3)];
            let t = a.intern(c, 1, [u.0, v.0, 0]);
            roots.push(if g.pick(2) == 0 { t } else { a.mk_not(t) });
        }
        let mut want = false;
        assignments(&a, |v| want |= eval(&a, &roots, v).iter().all(Bv::is_one));
        let r = solve(
            &a,
            &roots,
            &mut BatSolver::new(),
            Budget::UNLIMITED,
            &Job::default(),
        )
        .unwrap_or_else(|e| panic!("seed {seed}: {e:?}"));
        match r.answer {
            Answer::Sat(_) => assert!(want, "seed {seed}: sat, but no assignment exists"),
            Answer::Unsat { .. } => assert!(!want, "seed {seed}: unsat, but it has a model"),
            Answer::Unknown => panic!("seed {seed}: no budget"),
        }
        if want { sat += 1 } else { unsat += 1 }
    }
    assert!(
        sat > 500 && unsat > 500,
        "{sat} satisfiable, {unsat} unsatisfiable"
    );
}

/// The pool is emptied between two questions and never inside one: with a pool that is always
/// too full, the two sides of an equality still have their own polynomials.
#[test]
fn an_emptied_pool_keeps_the_polynomials_of_one_question() {
    let w = 8;
    let mut a = Arena::default();
    let (x, y) = (a.var("x", w), a.var("y", w));
    let (s, p) = (a.mk_add(x, y), a.mk_mul(x, y));
    let t = a.mk_add(s, p);
    let mut n = Normalizer::with_pool_limit(0);
    for (l, r) in [(s, p), (p, s), (s, t), (t, p)] {
        let e = n.eq(&mut a, l, r).unwrap_or_else(|| a.mk_eq(l, r));
        for (vx, vy) in [(0, 0), (1, 0), (2, 2), (3, 5), (255, 7)] {
            let v = [Bv::from_u64(w, vx), Bv::from_u64(w, vy)];
            let g = eval(&a, &[l, r, e], &v);
            assert_eq!(g[2].is_one(), g[0] == g[1], "{l:?} = {r:?} at {vx} {vy}");
        }
    }
}

/// The steps of the polynomials follow the size of the formula.
#[test]
fn many_equalities_over_one_sum_take_linear_work() {
    // Each partial sum is compared, so a walk of the whole sum for each is quadratic.
    let w = 8;
    let mut a = Arena::default();
    let (x, mut s) = (a.var("x", w), a.var("s", w));
    let mut norm = Normalizer::default();
    for i in 0..6000 {
        let v = a.var(&format!("v{i}"), w);
        s = a.intern(Op::Add, w, [s.0, v.0, 0]);
        let p = a.intern(Op::Mul, w, [v.0, x.0, 0]);
        norm.eq(&mut a, s, p);
    }
    assert!(norm.visited() < 2_000 * 6000, "{}", norm.visited());
}

/// A product of `n` variables has partial products of 1 to `n` variables.
#[test]
fn a_long_product_has_a_bounded_polynomial() {
    let w = 8;
    let mut a = Arena::default();
    let (x, mut p) = (a.var("x", w), a.var("p", w));
    for i in 0..30_000 {
        let v = a.var(&format!("v{i}"), w);
        p = a.intern(Op::Mul, w, [p.0, v.0, 0]);
    }
    let mut norm = Normalizer::default();
    let e = norm.eq(&mut a, p, x);
    assert!(norm.stored() < 100_000_000, "{}", norm.stored());
    if let Some(e) = e {
        let ones = vec![Bv::from_u64(w, 1); a.vars().len()];
        assert!(eval(&a, &[e], &ones)[0].is_one());
    }
}

/// A definition whose term reaches its own variable through a term that another definition
/// shares is a cycle: `v0 = t` and `t = v1 + 1` with `t = v1` by its form, at widths 5 and 8.
#[test]
fn a_definition_through_a_shared_term_is_not_cyclic() {
    for w in [5, 8] {
        let mut a = Arena::default();
        let (v0, v1) = (a.var("v0", w), a.var("v1", w));
        let k = a.small(w, 1 << (w - 1));
        let (q, r) = (a.mk_udiv(v1, k), a.mk_urem(v1, k));
        let p = a.mk_mul(q, k);
        let t = a.mk_add(p, r);
        let one = a.small(w, 1);
        let s = a.mk_add(v1, one);
        let roots = [a.mk_eq(v0, t), a.mk_eq(t, s)];
        let r = solve(
            &a,
            &roots,
            &mut BatSolver::new(),
            Budget::UNLIMITED,
            &Job::default(),
        );
        assert!(
            matches!(r.map(|o| o.answer), Ok(Answer::Unsat { .. })),
            "width {w}"
        );
    }
}

/// The coefficients of a complement are products of wide numbers: 100 rows of 64 by 64 limbs.
#[test]
fn the_work_of_a_complement_counts_the_products_of_limbs() {
    let work = |complement: bool| {
        let (w, mut a) = (4096, Arena::default());
        let mut t = a.var("x", w);
        for i in 1..100 {
            let v = a.var(&format!("v{i}"), w);
            t = a.intern(Op::Add, w, [t.0, v.0, 0]);
        }
        if complement {
            t = a.intern(Op::Not, w, [t.0, 0, 0]);
        }
        let (y, mut n) = (a.var("y", w), Normalizer::default());
        n.eq(&mut a, t, y);
        n.work()
    };
    let (without, with) = (work(false), work(true));
    assert!(with >= without + 100 * 64 * 64 / 16, "{without} and {with}");
}
