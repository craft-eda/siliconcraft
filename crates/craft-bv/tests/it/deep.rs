//! Terms of great depth and terms with many shared parts: the rewriter keeps its stack, and its
//! work follows the number of terms.

use craft_bv::eval::eval;
use craft_bv::simplify::simplify;
use craft_bv::{Arena, Bv, Op, TermId};

/// Far more than a stack of 2 MiB holds as calls.
const DEPTH: u32 = 50_000;

/// A chain of `DEPTH` operators over two variables, as the reader makes it, and its value under
/// `f`, the term that the rewriter must go through.
fn chain(w: u32, op: Op, f: impl FnOnce(&mut Arena, TermId) -> TermId) {
    let mut a = Arena::default();
    let mut t = a.var("x", w);
    for i in 0..DEPTH {
        let v = a.var(&format!("v{i}"), if op == Op::Concat { 1 } else { w });
        let w = if op == Op::Concat { w + i + 1 } else { w };
        t = match op {
            Op::Ite => {
                let c = a.intern(Op::Extract, 1, [v.0, 0, 0]);
                let k = a.small(w, u64::from(i % 200));
                a.intern(op, w, [c.0, k.0, t.0])
            }
            _ => a.intern(op, w, [t.0, v.0, 0]),
        };
    }
    let root = f(&mut a, t);
    let s = simplify(&a, &[root]);
    assert!(
        s.arena.len() < 100 * DEPTH as usize,
        "{op:?}: {} terms",
        s.arena.len()
    );
}

#[test]
fn a_part_of_a_deep_term_keeps_the_stack() {
    for op in [Op::And, Op::Xor, Op::Add, Op::Mul, Op::Ite] {
        chain(8, op, |a, t| {
            let (p, five) = (a.intern(Op::Extract, 4, [t.0, 0, 0]), a.small(4, 5));
            a.intern(Op::Ult, 1, [p.0, five.0, 0])
        });
    }
}

#[test]
fn an_equality_with_a_deep_choice_keeps_the_stack() {
    chain(8, Op::Ite, |a, t| {
        let c = a.small(8, 255);
        a.intern(Op::Eq, 1, [t.0, c.0, 0])
    });
}

#[test]
fn an_operator_on_a_deep_concatenation_keeps_the_stack() {
    chain(1, Op::Concat, |a, t| {
        let c = a.small(DEPTH + 1, 0x5555_5555_5555_5555);
        let m = a.intern(Op::Xor, DEPTH + 1, [t.0, c.0, 0]);
        let z = a.var("z", DEPTH + 1);
        a.intern(Op::Ult, 1, [m.0, z.0, 0])
    });
    chain(1, Op::Concat, |a, t| {
        let c = a.small(DEPTH + 1, 12345);
        a.intern(Op::Eq, 1, [t.0, c.0, 0])
    });
}

/// Each level uses the one below three times, so there are 3^60 ways down and 300 terms.
#[test]
fn a_part_of_a_shared_term_is_made_once() {
    for op in [Op::And, Op::Xor, Op::Mul, Op::Ite] {
        let mut a = Arena::default();
        let (y, mut t) = (a.var("y", 8), a.var("x", 8));
        for i in 0..60 {
            let s = a.intern(Op::Add, 8, [t.0, y.0, 0]);
            t = if op == Op::Ite {
                let c = a.var(&format!("c{i}"), 1);
                a.intern(op, 8, [c.0, t.0, s.0])
            } else {
                let m = a.intern(op, 8, [t.0, s.0, 0]);
                a.intern(Op::Add, 8, [m.0, t.0, 0])
            };
        }
        let (p, five) = (a.intern(Op::Extract, 4, [t.0, 0, 0]), a.small(4, 5));
        let root = a.intern(Op::Ult, 1, [p.0, five.0, 0]);
        let s = simplify(&a, &[root]);
        assert!(s.arena.len() < 2000, "{op:?}: {} terms", s.arena.len());
    }
}

/// Many variables are replaced by terms over one shared chain: each term gets its value once.
#[test]
fn a_model_is_completed_in_one_walk() {
    let n = 3000;
    let mut a = Arena::default();
    let (x, mut t, mut roots) = (a.var("x", 8), a.var("t", 8), Vec::new());
    for i in 0..n {
        let v = a.var(&format!("v{i}"), 8);
        t = a.intern(Op::Udiv, 8, [t.0, x.0, 0]);
        roots.push(a.intern(Op::Eq, 1, [v.0, t.0, 0]));
    }
    let s = simplify(&a, &roots);
    assert_eq!(s.assertions, []);
    let mut vars = vec![Bv::from_u64(8, 3); a.vars().len()];
    let count = s.complete(&mut vars);
    assert!(eval(&a, &roots, &vars).iter().all(Bv::is_one));
    assert!(count <= s.arena.len(), "{count} of {}", s.arena.len());
}

fn bin(a: &mut Arena, o: Op, x: TermId, y: TermId) -> TermId {
    let w = if matches!(o, Op::Eq | Op::Ult) {
        1
    } else {
        a.width(x)
    };
    a.intern(o, w, [x.0, y.0, 0])
}

/// Each pair of sums has a common summand, and the rule for it goes one level down.
#[test]
fn an_equality_of_deep_sums_keeps_the_stack() {
    let mut a = Arena::default();
    let (mut p, mut q) = (a.var("p", 8), a.var("q", 8));
    for i in 0..DEPTH {
        let v = a.var(&format!("v{i}"), 8);
        (p, q) = (bin(&mut a, Op::Add, p, v), bin(&mut a, Op::Add, q, v));
    }
    let e = bin(&mut a, Op::Eq, p, q);
    let s = simplify(&a, &[e]);
    assert_eq!(s.assertions, [], "the equality of p and q replaces p");
}

/// `t = u ^ (u + t')`, so that `t = 0` is `t' = 0`.
#[test]
fn an_equality_through_deep_sums_and_exclusive_ors_keeps_the_stack() {
    let mut a = Arena::default();
    let mut t = a.var("t", 8);
    for i in 0..DEPTH {
        let u = a.var(&format!("u{i}"), 8);
        let s = bin(&mut a, Op::Add, u, t);
        t = bin(&mut a, Op::Xor, u, s);
    }
    let z = a.small(8, 0);
    let e = bin(&mut a, Op::Eq, t, z);
    let s = simplify(&a, &[e]);
    assert_eq!(s.assertions, [], "the equality of t and 0 replaces t");
}

#[test]
fn an_and_with_a_deep_exclusive_or_keeps_the_stack() {
    let mut a = Arena::default();
    let (v, mut t) = (a.var("v", 8), a.var("t", 8));
    for _ in 0..DEPTH {
        t = bin(&mut a, Op::Xor, v, t);
    }
    let (m, z) = (bin(&mut a, Op::And, v, t), a.var("z", 8));
    let e = bin(&mut a, Op::Ult, m, z);
    let s = simplify(&a, &[e]);
    assert!(s.arena.len() < 3 * DEPTH as usize);
}

/// The two leaves of each and give the equality of the and one level down with ones, so there are
/// 2^60 ways down.
#[test]
fn an_equality_with_ones_of_a_shared_term_is_made_once() {
    let mut a = Arena::default();
    let mut t = a.var("t", 8);
    for i in 0..60 {
        let (x, y) = (a.var(&format!("x{i}"), 8), a.var(&format!("y{i}"), 8));
        let n = a.intern(Op::Not, 8, [t.0, 0, 0]);
        let [p, q] = [x, y].map(|v| {
            let s = bin(&mut a, Op::Add, v, n);
            let e = bin(&mut a, Op::Xor, v, s);
            a.intern(Op::Not, 8, [e.0, 0, 0])
        });
        t = bin(&mut a, Op::And, p, q);
    }
    let ones = a.small(8, 255);
    let e = bin(&mut a, Op::Eq, t, ones);
    let s = simplify(&a, &[e]);
    assert_eq!(s.assertions, [], "the equality of t and ones replaces t");
}

/// `t = (v % t' / t') * t'`, where `t = 0` asks for `t' = 0` two times.
#[test]
fn an_equality_with_zero_of_a_shared_divisor_is_made_once() {
    let mut a = Arena::default();
    let mut t = a.var("t", 8);
    for i in 0..60 {
        let v = a.var(&format!("v{i}"), 8);
        let r = bin(&mut a, Op::Urem, v, t);
        let d = bin(&mut a, Op::Udiv, r, t);
        t = bin(&mut a, Op::Mul, d, t);
    }
    let z = a.small(8, 0);
    let e = bin(&mut a, Op::Eq, t, z);
    let s = simplify(&a, &[e]);
    assert!(s.arena.len() < 1000, "{} terms", s.arena.len());
}

/// The condition of an if-then-else uses each level below it two times.
#[test]
fn the_leaves_of_a_shared_condition_are_found_in_one_walk() {
    let mut a = Arena::default();
    let (x, y, z) = (a.var("x", 8), a.var("y", 8), a.var("z", 8));
    let (p, q, mut c) = (a.var("p", 1), a.var("q", 1), a.var("c", 1));
    for i in 0..60 {
        let (p, q) = if i % 2 == 0 { (p, q) } else { (q, p) };
        let (m, s) = (bin(&mut a, Op::And, c, p), bin(&mut a, Op::Xor, c, q));
        c = bin(&mut a, Op::Xor, m, s);
    }
    let i = a.intern(Op::Ite, 8, [c.0, x.0, y.0]);
    let e = bin(&mut a, Op::Eq, i, z);
    let n = a.intern(Op::Not, 1, [e.0, 0, 0]);
    let l = bin(&mut a, Op::Ult, z, x);
    let s = simplify(&a, &[n, l]);
    assert_eq!(s.assertions.len(), 2);
}

/// All variables are equal to one: each is replaced in the first round, not one in each round.
#[test]
fn variables_that_are_equal_to_one_are_replaced_together() {
    for w in [1, 8] {
        let mut a = Arena::default();
        let c = a.var("c", w);
        let (mut roots, mut last) = (Vec::new(), c);
        for i in 0..200 {
            last = a.var(&format!("v{i}"), w);
            roots.push(bin(&mut a, Op::Eq, c, last));
        }
        let (y, z) = (a.var("y", w), a.var("z", w));
        let m = bin(&mut a, Op::And, last, y);
        roots.push(bin(&mut a, Op::Ult, m, z));
        let s = simplify(&a, &roots);
        assert!(s.rounds <= 4, "width {w}: {} rounds", s.rounds);
        assert!(s.assertions.len() <= 2, "width {w}: {:?}", s.assertions);
    }
}

/// Each level is a slice of a sum and an exclusive or over a constant. The terms of the full width
/// that stand for the slices have slices again.
#[test]
fn the_wide_rules_make_a_limited_number_of_terms() {
    let w = 32;
    let mut a = Arena::default();
    let (mut t, one) = (a.var("x", w), a.small(1, 1));
    for i in 0..200 {
        let v = a.var(&format!("v{i}"), w);
        let (x, m) = (bin(&mut a, Op::Xor, t, v), bin(&mut a, Op::And, t, v));
        let s = bin(&mut a, Op::Add, x, m);
        let h = a.intern(Op::Extract, w - 1, [s.0, 0, 0]);
        t = a.intern(Op::Concat, w, [h.0, one.0, 0]);
    }
    let y = a.var("y", w);
    let (e, l) = (bin(&mut a, Op::Eq, t, y), bin(&mut a, Op::Ult, y, t));
    let n = a.intern(Op::Not, 1, [e.0, 0, 0]);
    let without = simplify(&a, &[l]).arena.len();
    let s = simplify(&a, &[n, l]);
    assert!(
        s.arena.len() < 2 * without + 70_000,
        "{} terms, {without} without an equality",
        s.arena.len()
    );
}
