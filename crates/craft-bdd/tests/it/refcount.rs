//! Reference counting as in CUDD: results come back unreferenced; `reference` and `deref`
//! (`Cudd_Ref`, `Cudd_RecursiveDeref`) keep and release them; `garbage_collect` frees the dead.
use crate::common::*;
use craft_bdd::{Bdd, Manager};
use std::collections::HashSet;

/// Number of non-constant nodes of `f` that are not a variable projection function: the nodes
/// that exist beside the variable nodes the manager holds for itself.
fn non_var_nodes(m: &mut Manager, fs: &[Bdd]) -> usize {
    let mut seen = HashSet::new();
    let mut stack: Vec<Bdd> = fs.iter().map(|f| f.regular()).collect();
    let mut n = 0;
    while let Some(f) = stack.pop() {
        if m.is_constant(f) || !seen.insert(f) {
            continue;
        }
        let (t, e) = (m.then_child(f), m.else_child(f));
        if !(t == m.one() && e == m.zero()) {
            n += 1;
        }
        stack.push(t.regular());
        stack.push(e.regular());
    }
    n
}

#[test]
fn fresh_manager_is_clean() {
    let mut m = manager(10);
    for i in 0..10 {
        m.ith_var(i).unwrap();
    }
    assert_eq!(m.size(), 10);
    assert_eq!(m.dead(), 0);
    // keys counts every node of the unique table, constants included: Cudd_Init creates the
    // constants one, zero, +infinity and -infinity (cuddUniqueConst, cuddTable.c:1570-1571).
    assert_eq!(m.keys(), 10 + 4, "ten variable nodes and four constants");
}

#[test]
fn deref_everything_then_gc_returns_to_the_variable_nodes() {
    for n in [3u32, 6, 8] {
        let mut m = manager(n);
        for i in 0..n {
            m.ith_var(i).unwrap();
        }
        let base = m.keys();
        let base_count = m.node_count();
        let mut r = Rng(900 + u64::from(n));
        let fs: Vec<Bdd> = (0..12)
            .map(|_| random_expr(&mut r, n, 5).build(&mut m))
            .collect();
        for &f in &fs {
            let g = m.xor(f, fs[0]).unwrap();
            m.reference(g);
            m.deref(g);
        }
        for f in fs {
            m.deref(f);
        }
        m.garbage_collect();
        assert_eq!(m.dead(), 0, "n={n}: dead after garbage_collect");
        assert_eq!(m.keys(), base, "n={n}: keys back to the variable nodes");
        assert_eq!(m.node_count(), base_count, "n={n}: node count back");
    }
}

#[test]
fn deref_leaves_dead_nodes_until_garbage_collection() {
    let n = 8;
    let mut m = manager(n);
    for i in 0..n {
        m.ith_var(i).unwrap();
    }
    let base = m.keys();
    let e = random_expr(&mut Rng(31), n, 7);
    let f = e.build(&mut m);
    assert!(m.keys() > base, "the function has nodes of its own");
    m.deref(f);
    assert!(m.dead() > 0, "freed nodes are dead, not removed");
    m.garbage_collect();
    assert_eq!(m.dead(), 0);
    assert_eq!(m.keys(), base);
}

#[test]
fn referenced_functions_survive_garbage_collection() {
    let n = 8;
    let mut m = manager(n);
    for i in 0..n {
        m.ith_var(i).unwrap();
    }
    let base = m.keys();
    let mut r = Rng(5150);
    let es: Vec<Expr> = (0..6).map(|_| random_expr(&mut r, n, 6)).collect();
    let fs: Vec<Bdd> = es.iter().map(|e| e.build(&mut m)).collect();
    let sizes: Vec<usize> = fs.iter().map(|&f| m.dag_size(f)).collect();
    m.garbage_collect();
    assert_eq!(m.dead(), 0);
    for (i, &f) in fs.iter().enumerate() {
        assert_tt(&m, f, n, &es[i].tt(n), "after gc");
        assert_eq!(m.dag_size(f), sizes[i]);
    }
    // exactly the nodes of the referenced functions plus the variable nodes are left
    assert_eq!(
        m.keys() as usize,
        base as usize + non_var_nodes(&mut m, &fs)
    );
    // functions are still canonical after a collection
    for (i, e) in es.iter().enumerate() {
        assert_eq!(e.build(&mut m), fs[i]);
    }
}

#[test]
fn reference_counts_nest() {
    let n = 6;
    let mut m = manager(n);
    for i in 0..n {
        m.ith_var(i).unwrap();
    }
    let base = m.keys();
    let e = random_expr(&mut Rng(8), n, 6);
    let f = e.build(&mut m); // one reference
    m.reference(f); // two
    m.deref(f); // one
    m.garbage_collect();
    assert_tt(&m, f, n, &e.tt(n), "still referenced once");
    assert!(m.keys() > base);
    m.deref(f); // zero
    m.garbage_collect();
    assert_eq!(m.keys(), base);
    assert_eq!(m.dead(), 0);
}

#[test]
fn shared_subfunctions_stay_while_one_user_remains() {
    let n = 8;
    let mut m = manager(n);
    for i in 0..n {
        m.ith_var(i).unwrap();
    }
    let base = m.keys();
    let sub = random_expr(&mut Rng(12), n, 6);
    let s = sub.build(&mut m);
    let x = m.ith_var(0).unwrap();
    let y = m.ith_var(7).unwrap();
    let f = m.and(s, x).unwrap();
    m.reference(f);
    let g = m.or(s, y).unwrap();
    m.reference(g);
    m.deref(s);
    m.deref(f);
    m.garbage_collect();
    // g still holds the shared part
    let tg = tt_from_fn(n, |a| sub.eval(a) || (a >> 7) & 1 == 1);
    assert_tt(&m, g, n, &tg, "g after dropping f and s");
    assert_eq!(
        m.keys() as usize,
        base as usize + non_var_nodes(&mut m, &[g])
    );
    m.deref(g);
    m.garbage_collect();
    assert_eq!(m.keys(), base);
}

#[test]
fn constants_and_variables_can_be_referenced_and_dereferenced() {
    let mut m = manager(3);
    let base = m.keys();
    let (one, zero) = (m.one(), m.zero());
    m.reference(one);
    m.reference(zero);
    m.deref(one);
    m.deref(zero);
    let v = m.ith_var(1).unwrap();
    m.reference(v);
    m.deref(v);
    m.garbage_collect();
    assert_eq!(m.keys(), base);
    assert_eq!(m.dead(), 0);
}

#[test]
fn new_var_adds_one_node() {
    let mut m = manager(2);
    let k = m.keys();
    let v = m.new_var().unwrap();
    assert_eq!(m.keys(), k + 1);
    assert_eq!(m.size(), 3);
    assert_eq!(m.node_index(v), 2);
    m.garbage_collect();
    assert_eq!(m.keys(), k + 1, "the variable node is held by the manager");
}
