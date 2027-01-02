//! The node walk (`is_constant`, `node_index`, `then_child`, `else_child`, complement bit) and
//! `dag_size` against the structure the oracle expects of a reduced ordered BDD with complement
//! edges (CUDD: the then edge is never complemented).
use crate::common::*;
use craft_bdd::{Bdd, Manager};
use std::collections::HashSet;

fn regular_nodes(m: &Manager, f: Bdd) -> Vec<Bdd> {
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    let mut stack = vec![f.regular()];
    while let Some(f) = stack.pop() {
        if m.is_constant(f) || !seen.insert(f) {
            continue;
        }
        order.push(f);
        stack.push(m.then_child(f).regular());
        stack.push(m.else_child(f).regular());
    }
    order
}

#[test]
fn variable_nodes() {
    let mut m = manager(5);
    for i in 0..5 {
        let v = m.ith_var(i).unwrap();
        assert!(!v.is_complement());
        assert!(!m.is_constant(v));
        assert_eq!(m.node_index(v), i);
        assert_eq!(m.then_child(v), m.one());
        assert_eq!(m.else_child(v), m.zero());
        let nv = Manager::not(v);
        assert!(nv.is_complement());
        assert_eq!(nv.regular(), v);
        assert_eq!(m.node_index(nv), i);
        // the children are those of the regular node: complementing is the caller's job
        assert_eq!(m.then_child(nv), m.one());
        assert_eq!(m.else_child(nv), m.zero());
        assert_eq!(m.dag_size(v), 2, "variable node plus constant");
        assert_eq!(m.dag_size(nv), 2);
    }
    assert!(m.is_constant(m.one()) && m.is_constant(m.zero()));
    assert_eq!(m.dag_size(m.one()), 1);
    assert_eq!(m.dag_size(m.zero()), 1);
}

#[test]
fn structure_of_random_functions() {
    for n in 2..=8u32 {
        for round in 0..25u64 {
            let mut r = Rng(0xa1b2 ^ (u64::from(n) << 24) ^ round);
            let mut m = manager(n);
            let f = random_expr(&mut r, n, 6).build(&mut m);
            let nodes = regular_nodes(&m, f);
            assert_eq!(
                m.dag_size(f),
                nodes.len() + 1,
                "dag_size counts the nodes and the constant"
            );
            assert_eq!(m.dag_size(Manager::not(f)), m.dag_size(f));
            for &x in &nodes {
                assert!(!x.is_complement());
                let (t, e) = (m.then_child(x), m.else_child(x));
                assert!(!t.is_complement(), "then edge complemented");
                assert_ne!(t, e, "redundant node");
                assert!(m.node_index(x) < n);
                for c in [t, e] {
                    if !m.is_constant(c) {
                        assert!(
                            m.read_perm(m.node_index(c)) > m.read_perm(m.node_index(x)),
                            "order violated"
                        );
                    }
                }
            }
            // each variable that is in the support labels at least one node, and no other does
            let labels: Vec<u32> = {
                let mut v: Vec<u32> = nodes.iter().map(|&x| m.node_index(x)).collect();
                v.sort_unstable();
                v.dedup();
                v
            };
            assert_eq!(labels, m.support_indices(f));
            // handles of distinct nodes are distinct: no two nodes with the same triple
            let triples: HashSet<(u32, Bdd, Bdd)> = nodes
                .iter()
                .map(|&x| (m.node_index(x), m.then_child(x), m.else_child(x)))
                .collect();
            assert_eq!(triples.len(), nodes.len());
        }
    }
}

#[test]
fn node_walk_evaluates_like_the_oracle_with_complement_edges() {
    for n in 1..=8u32 {
        let mut r = Rng(0x77 + u64::from(n));
        let mut m = manager(n);
        for _ in 0..20 {
            let e = random_expr(&mut r, n, 6);
            let f = e.build(&mut m);
            assert_tt(&m, f, n, &e.tt(n), "walk of f");
            assert_tt(
                &m,
                Manager::not(f),
                n,
                &e.tt(n).iter().map(|b| !b).collect(),
                "walk of !f",
            );
        }
    }
}

#[test]
fn xor_chain_uses_complement_edges() {
    // parity of n variables: n nodes plus the constant thanks to complement edges
    let n = 8;
    let mut m = manager(n);
    let mut f = m.zero();
    m.reference(f);
    for i in 0..n {
        let v = m.ith_var(i).unwrap();
        let g = m.xor(f, v).unwrap();
        m.reference(g);
        m.deref(f);
        f = g;
    }
    assert_eq!(m.dag_size(f), n as usize + 1);
    assert_eq!(m.count_minterm(f, n), 128.0);
    assert_eq!(m.support_indices(f), (0..n).collect::<Vec<_>>());
    // every node has the same function below on both edges up to complement
    for x in regular_nodes(&m, f) {
        let (t, e) = (m.then_child(x), m.else_child(x));
        if !m.is_constant(t) {
            assert_eq!(t.regular(), e.regular());
            assert_ne!(t.is_complement(), e.is_complement());
        }
    }
}
