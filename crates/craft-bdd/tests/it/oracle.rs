//! Every operation of the contract against truth tables: seeded random formulas, exhaustive
//! assignments, 1 to 8 variables.
use crate::common::*;
use craft_bdd::{Bdd, Manager};

const ROUNDS: u64 = 40;

/// Runs `body` on random formulas f, g, h (all referenced) for n = 1..=8.
fn for_random(seed: u64, mut body: impl FnMut(&mut Manager, u32, &mut Rng, [(Bdd, Tt); 3])) {
    for n in 1..=8u32 {
        for round in 0..ROUNDS {
            let mut r = Rng(seed ^ (u64::from(n) << 32) ^ round);
            let mut m = manager(n);
            let depth = 2 + (round % 4) as u32;
            let es: Vec<Expr> = (0..3).map(|_| random_expr(&mut r, n, depth)).collect();
            let bs: Vec<Bdd> = es.iter().map(|e| e.build(&mut m)).collect();
            let ts: Vec<Tt> = es.iter().map(|e| e.tt(n)).collect();
            for i in 0..3 {
                assert_tt(&m, bs[i], n, &ts[i], "built formula");
            }
            body(
                &mut m,
                n,
                &mut r,
                [
                    (bs[0], ts[0].clone()),
                    (bs[1], ts[1].clone()),
                    (bs[2], ts[2].clone()),
                ],
            );
        }
    }
}

fn zip3(a: &Tt, b: &Tt, c: &Tt, f: impl Fn(bool, bool, bool) -> bool) -> Tt {
    (0..a.len()).map(|i| f(a[i], b[i], c[i])).collect()
}

#[test]
fn constants_and_not() {
    let m = manager(3);
    assert_ne!(m.one(), m.zero());
    assert_eq!(Manager::not(m.one()), m.zero());
    assert_eq!(Manager::not(m.zero()), m.one());
    assert!(m.is_constant(m.one()));
    assert!(m.is_constant(m.zero()));
    assert!(!m.one().is_complement());
    assert!(m.zero().is_complement());
    assert_eq!(m.zero().regular(), m.one());
    assert_eq!(m.one().regular(), m.one());
    assert!(eval(&m, m.one(), 0));
    assert!(!eval(&m, m.zero(), 0));
}

#[test]
fn not_is_involution_and_complement_bit() {
    for_random(1, |m, n, _, [(f, tf), ..]| {
        let nf = Manager::not(f);
        assert_eq!(Manager::not(nf), f);
        assert_ne!(nf, f);
        assert_ne!(nf.is_complement(), f.is_complement());
        assert_eq!(nf.regular(), f.regular());
        assert!(!f.regular().is_complement());
        assert_tt(m, nf, n, &tf.iter().map(|b| !b).collect(), "not");
    });
}

#[test]
fn ite_and_or_xor_xnor() {
    for_random(2, |m, n, _, [(f, tf), (g, tg), (h, th)]| {
        let r = m.ite(f, g, h).unwrap();
        assert_tt(
            m,
            r,
            n,
            &zip3(&tf, &tg, &th, |a, b, c| if a { b } else { c }),
            "ite",
        );
        let r = m.and(f, g).unwrap();
        assert_tt(m, r, n, &zip3(&tf, &tg, &th, |a, b, _| a && b), "and");
        let r = m.or(f, g).unwrap();
        assert_tt(m, r, n, &zip3(&tf, &tg, &th, |a, b, _| a || b), "or");
        let r = m.xor(f, g).unwrap();
        assert_tt(m, r, n, &zip3(&tf, &tg, &th, |a, b, _| a ^ b), "xor");
        let r = m.xnor(f, g).unwrap();
        assert_tt(m, r, n, &zip3(&tf, &tg, &th, |a, b, _| a == b), "xnor");
    });
}

#[test]
fn limited_operations_with_a_large_limit_equal_the_unlimited_ones() {
    for_random(3, |m, n, _, [(f, tf), (g, tg), (h, th)]| {
        let big = 1 << 24;
        let r = m.ite_limit(f, g, h, big).unwrap();
        assert_eq!(r, m.ite(f, g, h).unwrap());
        assert_tt(
            m,
            r,
            n,
            &zip3(&tf, &tg, &th, |a, b, c| if a { b } else { c }),
            "ite_limit",
        );
        let r = m.and_limit(f, g, big).unwrap();
        assert_eq!(r, m.and(f, g).unwrap());
        assert_tt(m, r, n, &zip3(&tf, &tg, &th, |a, b, _| a && b), "and_limit");
        let r = m.or_limit(f, g, big).unwrap();
        assert_eq!(r, m.or(f, g).unwrap());
        assert_tt(m, r, n, &zip3(&tf, &tg, &th, |a, b, _| a || b), "or_limit");
        let r = m.xnor_limit(f, g, big).unwrap();
        assert_eq!(r, m.xnor(f, g).unwrap());
        assert_tt(
            m,
            r,
            n,
            &zip3(&tf, &tg, &th, |a, b, _| a == b),
            "xnor_limit",
        );
    });
}

#[test]
fn leq_is_implication() {
    for_random(4, |m, _, _, [(f, tf), (g, tg), _]| {
        let want = tf.iter().zip(&tg).all(|(a, b)| !a || *b);
        assert_eq!(m.leq(f, g), want, "leq(f, g)");
        let want = tg.iter().zip(&tf).all(|(a, b)| !a || *b);
        assert_eq!(m.leq(g, f), want, "leq(g, f)");
        assert!(m.leq(f, f));
        assert!(m.leq(m.zero(), f));
        assert!(m.leq(f, m.one()));
        let a = m.and(f, g).unwrap();
        assert!(m.leq(a, f) && m.leq(a, g));
        let o = m.or(f, g).unwrap();
        assert!(m.leq(f, o) && m.leq(g, o));
        // comparison with a complemented argument
        let nf = Manager::not(f);
        assert_eq!(m.leq(nf, g), tf.iter().zip(&tg).all(|(a, b)| *a || *b));
    });
}

#[test]
fn compute_cube_with_and_without_phase() {
    for_random(5, |m, n, r, _| {
        let vars = random_vars(r, n);
        let vs: Vec<Bdd> = vars.iter().map(|&v| m.ith_var(v).unwrap()).collect();
        let c = m.compute_cube(&vs, None).unwrap();
        let want = tt_from_fn(n, |a| vars.iter().all(|&v| (a >> v) & 1 == 1));
        assert_tt(m, c, n, &want, "cube, all positive");
        let phase: Vec<bool> = vars.iter().map(|_| r.bit()).collect();
        let c = m.compute_cube(&vs, Some(&phase)).unwrap();
        let want = tt_from_fn(n, |a| {
            vars.iter()
                .zip(&phase)
                .all(|(&v, &p)| ((a >> v) & 1 == 1) == p)
        });
        assert_tt(m, c, n, &want, "cube with phases");
        let empty = m.compute_cube(&[], None).unwrap();
        assert_eq!(empty, m.one());
    });
}

fn exist_tt(t: &Tt, n: u32, vars: &[u32]) -> Tt {
    tt_from_fn(n, |a| {
        (0..1u32 << vars.len()).any(|k| {
            let mut b = a;
            for (j, &v) in vars.iter().enumerate() {
                b = (b & !(1 << v)) | (((k >> j) & 1) << v);
            }
            t[b as usize]
        })
    })
}

fn univ_tt(t: &Tt, n: u32, vars: &[u32]) -> Tt {
    let neg: Tt = t.iter().map(|b| !b).collect();
    exist_tt(&neg, n, vars).iter().map(|b| !b).collect()
}

#[test]
fn exist_and_univ_abstract() {
    for_random(6, |m, n, r, [(f, tf), ..]| {
        let vars = random_vars(r, n);
        let c = cube_of(m, &vars);
        let e = m.exist_abstract(f, c).unwrap();
        assert_tt(m, e, n, &exist_tt(&tf, n, &vars), "exist_abstract");
        let e2 = m.exist_abstract_limit(f, c, 1 << 24).unwrap();
        assert_eq!(e, e2);
        let u = m.univ_abstract(f, c).unwrap();
        assert_tt(m, u, n, &univ_tt(&tf, n, &vars), "univ_abstract");
        // duality
        let nf = Manager::not(f);
        let ne = m.exist_abstract(nf, c).unwrap();
        assert_eq!(u, Manager::not(ne));
        // an empty cube abstracts nothing
        let one = m.one();
        assert_eq!(m.exist_abstract(f, one).unwrap(), f);
        assert_eq!(m.univ_abstract(f, one).unwrap(), f);
        // the abstracted variables leave the support
        for v in m.support_indices(e) {
            assert!(!vars.contains(&v), "variable {v} still in the support");
        }
    });
}

fn support_tt(t: &Tt, n: u32) -> Vec<u32> {
    (0..n)
        .filter(|&v| (0..1u32 << n).any(|a| t[a as usize] != t[(a ^ (1 << v)) as usize]))
        .collect()
}

#[test]
fn support_indices_match_dependence() {
    for_random(7, |m, n, _, [(f, tf), (g, tg), _]| {
        assert_eq!(m.support_indices(f), support_tt(&tf, n));
        assert_eq!(m.support_indices(g), support_tt(&tg, n));
        assert_eq!(m.support_indices(Manager::not(f)), support_tt(&tf, n));
        assert!(m.support_indices(m.one()).is_empty());
        assert!(m.support_indices(m.zero()).is_empty());
    });
}

#[test]
fn count_minterm_counts_assignments() {
    for_random(8, |m, n, _, [(f, tf), ..]| {
        let c = count_true(&tf) as f64;
        assert_eq!(m.count_minterm(f, n), c);
        assert_eq!(m.count_minterm(Manager::not(f), n), (1u64 << n) as f64 - c);
        assert_eq!(m.count_minterm(f, n + 3), c * 8.0);
        assert_eq!(m.count_minterm(m.one(), n), (1u64 << n) as f64);
        assert_eq!(m.count_minterm(m.zero(), n), 0.0);
    });
}

#[test]
fn compose_substitutes_a_function() {
    for_random(9, |m, n, r, [(f, tf), (g, tg), _]| {
        let v = r.below(u64::from(n)) as u32;
        let c = m.compose(f, g, v).unwrap();
        let want = tt_from_fn(n, |a| {
            let gv = u32::from(tg[a as usize]);
            tf[((a & !(1 << v)) | (gv << v)) as usize]
        });
        assert_tt(m, c, n, &want, "compose");
        // substituting a variable by itself changes nothing
        let x = m.ith_var(v).unwrap();
        assert_eq!(m.compose(f, x, v).unwrap(), f);
        // substituting a constant is the cofactor
        let one = m.one();
        let c1 = m.compose(f, one, v).unwrap();
        assert_tt(
            m,
            c1,
            n,
            &tt_from_fn(n, |a| tf[(a | (1 << v)) as usize]),
            "compose by one",
        );
        let zero = m.zero();
        let c0 = m.compose(f, zero, v).unwrap();
        assert_tt(
            m,
            c0,
            n,
            &tt_from_fn(n, |a| tf[(a & !(1 << v)) as usize]),
            "compose by zero",
        );
    });
}

#[test]
fn cofactor_constrain_restrict_by_a_cube_are_the_cofactor() {
    for_random(10, |m, n, r, [(f, tf), ..]| {
        // random cube of literals
        let vars = random_vars(r, n);
        let phase: Vec<bool> = vars.iter().map(|_| r.bit()).collect();
        let vs: Vec<Bdd> = vars.iter().map(|&v| m.ith_var(v).unwrap()).collect();
        let cube = m.compute_cube(&vs, Some(&phase)).unwrap();
        m.reference(cube);
        let want = tt_from_fn(n, |a| {
            let mut b = a;
            for (&v, &p) in vars.iter().zip(&phase) {
                b = (b & !(1 << v)) | (u32::from(p) << v);
            }
            tf[b as usize]
        });
        let c = m.cofactor(f, cube).unwrap();
        assert_tt(m, c, n, &want, "cofactor");
        let k = m.constrain(f, cube).unwrap();
        assert_eq!(k, c, "constrain by a cube");
        let s = m.restrict(f, cube).unwrap();
        assert_eq!(s, c, "restrict by a cube");
        for v in m.support_indices(c) {
            assert!(!vars.contains(&v));
        }
    });
}

#[test]
fn constrain_and_restrict_agree_with_f_on_the_care_set() {
    for_random(11, |m, n, _, [(f, tf), (c, tc), _]| {
        let k = m.constrain(f, c).unwrap();
        let s = m.restrict(f, c).unwrap();
        let (tk, ts) = (tt(m, k, n), tt(m, s, n));
        for a in 0..1usize << n {
            if tc[a] {
                assert_eq!(tk[a], tf[a], "constrain differs on the care set at {a:#b}");
                assert_eq!(ts[a], tf[a], "restrict differs on the care set at {a:#b}");
            }
        }
        // restrict does not add variables to the support of f
        let sf = m.support_indices(f);
        for v in m.support_indices(s) {
            assert!(sf.contains(&v), "restrict added variable {v}");
        }
        // trivial cases
        let one = m.one();
        assert_eq!(m.restrict(f, one).unwrap(), f);
        assert_eq!(m.constrain(f, one).unwrap(), f);
        // Cudd_bddRestrict tests c == 0 before it tests for a constant f (cuddGenCof.c:181-182)
        assert_eq!(
            m.restrict(one, c).unwrap(),
            if c == m.zero() { m.zero() } else { one }
        );
        let zero = m.zero();
        // Cudd_bddRestrict returns 0 for c == 0 before it looks at f (cuddGenCof.c:181)
        assert_eq!(m.restrict(f, zero).unwrap(), zero);
        assert_eq!(m.constrain(f, zero).unwrap(), zero);
        let nf = Manager::not(f);
        if !m.is_constant(f) {
            assert_eq!(m.restrict(f, f).unwrap(), one);
            assert_eq!(m.constrain(f, nf).unwrap(), zero);
        }
        assert_eq!(
            m.constrain(f, f).unwrap(),
            if tf.iter().any(|&b| b) { one } else { m.zero() }
        );
    });
}

#[test]
fn ite_special_cases_return_the_operand() {
    for_random(12, |m, _, _, [(f, _), (g, _), _]| {
        let (one, zero) = (m.one(), m.zero());
        assert_eq!(m.ite(one, f, g).unwrap(), f);
        assert_eq!(m.ite(zero, f, g).unwrap(), g);
        assert_eq!(m.ite(f, one, zero).unwrap(), f);
        assert_eq!(m.ite(f, zero, one).unwrap(), Manager::not(f));
        assert_eq!(m.ite(f, g, g).unwrap(), g);
        assert_eq!(m.and(f, one).unwrap(), f);
        assert_eq!(m.and(f, zero).unwrap(), zero);
        assert_eq!(m.or(f, zero).unwrap(), f);
        assert_eq!(m.or(f, one).unwrap(), one);
        assert_eq!(m.xor(f, f).unwrap(), zero);
        assert_eq!(m.xnor(f, f).unwrap(), one);
        assert_eq!(m.and(f, Manager::not(f)).unwrap(), zero);
    });
}

#[test]
fn variables_new_var_and_ith_var() {
    let mut m = manager(3);
    assert_eq!(m.size(), 3);
    let v1 = m.ith_var(1).unwrap();
    assert_eq!(m.ith_var(1).unwrap(), v1, "the variable node is unique");
    assert_eq!(m.node_index(v1), 1);
    // ith_var past the end creates the missing variables
    let v5 = m.ith_var(5).unwrap();
    assert_eq!(m.size(), 6);
    assert_eq!(m.node_index(v5), 5);
    let nv = m.new_var().unwrap();
    assert_eq!(m.size(), 7);
    assert_eq!(m.node_index(nv), 6);
    assert_eq!(m.read_perm(6), 6, "a new variable goes to the last level");
    assert_eq!(m.read_inv_perm(6), 6);
    assert_eq!(m.ith_var(6).unwrap(), nv);
    for a in 0..1u32 << 7 {
        assert_eq!(eval(&m, nv, u64::from(a)), (a >> 6) & 1 == 1);
    }
}
