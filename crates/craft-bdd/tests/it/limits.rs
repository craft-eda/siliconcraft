//! Limits: `*_limit` and `set_max_live` fail with `Err(TooManyNodes)` and leave a usable manager.
//!
//! CUDD checks `maxLive` only when it needs a fresh node and its free list is empty
//! (`cuddAllocNode`), so a limit test needs operations that allocate thousands of nodes. The
//! operands are f = OR_i x_i & y_i and g = OR_i x_i & y_(i+1 mod k) with all x variables before
//! all y variables (variable i is x_i, variable k + j is y_j): 2^(k+1) - 1 nodes each. The
//! numbers asserted (unlimited result sizes, which operations fail at limit 1) are those of real
//! CUDD 3.0.0 for k = 11 (reference harness, mode `limits`).
use crate::common::*;
use craft_bdd::{Bdd, Error, Manager};

const K: u32 = 11;

/// Referenced `OR_i x_i & y_((i + shift) mod k)`.
fn pairs(m: &mut Manager, k: u32, shift: u32) -> Bdd {
    let mut f = m.zero();
    m.reference(f);
    for i in 0..k {
        let x = m.ith_var(i).unwrap();
        let y = m.ith_var(k + (i + shift) % k).unwrap();
        let t = m.and(x, y).unwrap();
        m.reference(t);
        let g = m.or(f, t).unwrap();
        m.reference(g);
        m.deref(t);
        m.deref(f);
        f = g;
    }
    f
}

fn pairs_eval(k: u32, shift: u32, a: u64) -> bool {
    (0..k).any(|i| (a >> i) & 1 == 1 && (a >> (k + (i + shift) % k)) & 1 == 1)
}

fn samples(k: u32) -> Vec<u64> {
    let mut r = Rng(0x5a17 ^ u64::from(k));
    (0..4000)
        .map(|_| {
            let (a, b) = (r.next(), r.next());
            // mix dense and sparse assignments
            let m = match r.below(3) {
                0 => a & b,
                1 => a | b,
                _ => a,
            };
            m & ((1u64 << (2 * k)) - 1)
        })
        .collect()
}

#[track_caller]
fn assert_samples(m: &Manager, f: Bdd, k: u32, want: impl Fn(u64) -> bool, what: &str) {
    for a in samples(k) {
        assert_eq!(eval(m, f, a), want(a), "{what} at assignment {a:#b}");
    }
}

#[test]
fn helper_builds_the_expected_functions() {
    let mut m = manager(8);
    let f = pairs(&mut m, 4, 0);
    assert_eq!(m.dag_size(f), 31);
    assert_tt(
        &m,
        f,
        8,
        &tt_from_fn(8, |a| pairs_eval(4, 0, u64::from(a))),
        "f",
    );
    let g = pairs(&mut m, 4, 1);
    assert_tt(
        &m,
        g,
        8,
        &tt_from_fn(8, |a| pairs_eval(4, 1, u64::from(a))),
        "g",
    );
}

#[derive(Clone, Copy, Debug)]
enum Op {
    And,
    OrNotG,
    Xnor,
    IteVar0,
    ExistVar10OfFg,
}

/// (op, unlimited dag size of real CUDD for k = 11)
const OPS: [(Op, usize); 5] = [
    (Op::And, 7592),
    (Op::OrNotG, 6377),
    (Op::Xnor, 7645),
    (Op::IteVar0, 8440),
    (Op::ExistVar10OfFg, 4330),
];

struct Setup {
    m: Manager,
    a: Bdd,
    b: Bdd,
    h: Bdd,
}

fn setup(op: Op) -> Setup {
    let mut m = manager(2 * K);
    let f = pairs(&mut m, K, 0);
    let g = pairs(&mut m, K, 1);
    let h = m.ith_var(0).unwrap();
    match op {
        Op::ExistVar10OfFg => {
            let fg = m.and(f, g).unwrap();
            m.reference(fg);
            let c = cube_of(&mut m, &[10]);
            Setup {
                m,
                a: fg,
                b: g,
                h: c,
            }
        }
        _ => Setup { m, a: f, b: g, h },
    }
}

fn run(s: &mut Setup, op: Op, limit: Option<u32>) -> Result<Bdd, Error> {
    let (a, b, h) = (s.a, s.b, s.h);
    let m = &mut s.m;
    match (op, limit) {
        (Op::And, Some(l)) => m.and_limit(a, b, l),
        (Op::And, None) => m.and(a, b),
        (Op::OrNotG, Some(l)) => m.or_limit(a, Manager::not(b), l),
        (Op::OrNotG, None) => m.or(a, Manager::not(b)),
        (Op::Xnor, Some(l)) => m.xnor_limit(a, b, l),
        (Op::Xnor, None) => m.xnor(a, b),
        (Op::IteVar0, Some(l)) => m.ite_limit(a, b, h, l),
        (Op::IteVar0, None) => m.ite(a, b, h),
        (Op::ExistVar10OfFg, Some(l)) => m.exist_abstract_limit(a, h, l),
        (Op::ExistVar10OfFg, None) => m.exist_abstract(a, h),
    }
}

fn want(op: Op, a: u64) -> bool {
    let (f, g) = (pairs_eval(K, 0, a), pairs_eval(K, 1, a));
    match op {
        Op::And => f && g,
        Op::OrNotG => f || !g,
        Op::Xnor => f == g,
        Op::IteVar0 => {
            if f {
                g
            } else {
                a & 1 == 1
            }
        }
        Op::ExistVar10OfFg => {
            (f && g) || {
                let (f1, g1) = (
                    pairs_eval(K, 0, a ^ (1 << 10)),
                    pairs_eval(K, 1, a ^ (1 << 10)),
                );
                f1 && g1
            }
        }
    }
}

#[test]
fn limited_operation_fails_with_too_many_nodes_and_the_manager_stays_usable() {
    for (op, cudd_size) in OPS {
        let mut s = setup(op);
        let max_live = s.m.read_max_live();
        assert_eq!(
            run(&mut s, op, Some(1)),
            Err(Error::TooManyNodes),
            "{op:?} with limit 1"
        );
        assert_eq!(
            s.m.read_max_live(),
            max_live,
            "{op:?}: the limit is not kept"
        );
        // operands are intact
        assert_samples(&s.m, s.b, K, |a| pairs_eval(K, 1, a), "g after the failure");
        // the same operation without a limit works and is right
        let r = run(&mut s, op, None).unwrap();
        assert_samples(
            &s.m,
            r,
            K,
            |a| want(op, a),
            &format!("{op:?} after the failure"),
        );
        assert_eq!(s.m.dag_size(r), cudd_size, "{op:?}: dag size of the result");
        // a large limit gives the same handle
        assert_eq!(
            run(&mut s, op, Some(1 << 24)),
            Ok(r),
            "{op:?} with a large limit"
        );
    }
}

#[test]
fn nothing_stays_live_after_a_failed_limited_operation() {
    let mut s = setup(Op::And);
    let live = s.m.keys() - s.m.dead();
    assert_eq!(run(&mut s, Op::And, Some(1)), Err(Error::TooManyNodes));
    s.m.garbage_collect();
    assert_eq!(s.m.keys() - s.m.dead(), live);
    assert_eq!(s.m.dead(), 0);
    assert_eq!(s.m.keys(), live);
}

#[test]
fn a_limit_counts_new_nodes_only() {
    // all nodes of the result exist already: limit 1 is enough
    let mut s = setup(Op::And);
    let r = run(&mut s, Op::And, None).unwrap();
    s.m.reference(r);
    assert_eq!(run(&mut s, Op::And, Some(1)), Ok(r));
    let (a, m) = (s.a, &mut s.m);
    assert_eq!(m.and_limit(a, a, 1), Ok(a));
    assert_eq!(m.and_limit(a, m.one(), 1), Ok(a));
    assert_eq!(m.and_limit(a, m.zero(), 1), Ok(m.zero()));
}

#[test]
fn default_max_live_is_unbounded_and_settable() {
    let mut m = manager(4);
    assert_eq!(m.read_max_live(), u32::MAX, "Cudd_Init sets maxLive to ~0");
    m.set_max_live(12345);
    assert_eq!(m.read_max_live(), 12345);
}

#[test]
fn set_max_live_fails_an_operation_and_the_manager_stays_usable() {
    let mut s = setup(Op::And);
    let live = s.m.keys() - s.m.dead();
    s.m.set_max_live(live + 2);
    assert_eq!(run(&mut s, Op::And, None), Err(Error::TooManyNodes));
    assert_eq!(run(&mut s, Op::Xnor, None), Err(Error::TooManyNodes));
    assert_eq!(
        s.m.read_max_live(),
        live + 2,
        "a failed operation does not change maxLive"
    );
    assert_samples(&s.m, s.a, K, |a| pairs_eval(K, 0, a), "f after failures");
    assert_samples(&s.m, s.b, K, |a| pairs_eval(K, 1, a), "g after failures");
    // lifting the bound makes the same operation succeed
    s.m.set_max_live(u32::MAX);
    let r = run(&mut s, Op::And, None).unwrap();
    assert_samples(
        &s.m,
        r,
        K,
        |a| want(Op::And, a),
        "and after lifting the bound",
    );
    assert_eq!(s.m.dag_size(r), 7592);
}

#[test]
fn operations_that_need_no_new_node_succeed_under_a_tight_bound() {
    let mut s = setup(Op::And);
    let live = s.m.keys() - s.m.dead();
    s.m.set_max_live(live);
    let (f, m) = (s.a, &mut s.m);
    assert_eq!(m.and(f, f), Ok(f));
    assert_eq!(m.or(f, m.zero()), Ok(f));
    assert_eq!(m.ite(m.one(), f, m.zero()), Ok(f));
    assert_eq!(m.xor(f, f), Ok(m.zero()));
}

#[test]
fn a_limit_of_u32_max_means_no_limit() {
    let mut s = setup(Op::And);
    let live = s.m.keys() - s.m.dead();
    assert!(live > 0, "the sum with the live count would wrap");
    let limited = s.m.and_limit(s.a, s.b, u32::MAX).unwrap();
    let plain = s.m.and(s.a, s.b).unwrap();
    assert_eq!(limited, plain);
}

#[test]
fn a_failed_table_resize_leaves_the_counts_of_a_fresh_manager() {
    let mut m = manager(4);
    m.set_max_live(0);
    assert_eq!(m.ith_var(3000), Err(Error::TooManyNodes));
    m.set_max_live(u32::MAX);
    m.garbage_collect();
    let fresh = manager(4);
    assert_eq!(m.size(), fresh.size());
    assert_eq!(m.keys(), fresh.keys());
    assert_eq!(m.dead(), fresh.dead());
    assert_eq!(m.node_count(), fresh.node_count());
}
