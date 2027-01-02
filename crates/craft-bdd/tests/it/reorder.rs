//! Reordering: `shuffle_heap` and `reduce_heap_sift` keep every function and leave the manager
//! canonical under the new order.
use crate::common::*;
use craft_bdd::{Bdd, Manager};

fn random_perm(r: &mut Rng, n: u32) -> Vec<u32> {
    let mut p: Vec<u32> = (0..n).collect();
    for i in (1..p.len()).rev() {
        p.swap(i, r.below(i as u64 + 1) as usize);
    }
    p
}

fn check_perm(m: &Manager, n: u32) {
    let mut seen = vec![false; n as usize];
    for i in 0..n {
        let l = m.read_perm(i);
        assert!(l < n);
        assert!(!seen[l as usize], "two variables on level {l}");
        seen[l as usize] = true;
        assert_eq!(m.read_inv_perm(l), i, "inverse permutation");
    }
}

#[test]
fn fresh_order_is_the_identity() {
    let m = manager(9);
    for i in 0..9 {
        assert_eq!(m.read_perm(i), i);
        assert_eq!(m.read_inv_perm(i), i);
    }
}

#[test]
fn shuffle_heap_sets_the_order_and_keeps_the_functions() {
    for n in 2..=8u32 {
        for round in 0..15u64 {
            let mut r = Rng(0x5eed_f00d ^ (u64::from(n) << 24) ^ round);
            let mut m = manager(n);
            let es: Vec<Expr> = (0..4).map(|_| random_expr(&mut r, n, 5)).collect();
            let fs: Vec<Bdd> = es.iter().map(|e| e.build(&mut m)).collect();
            let perm = random_perm(&mut r, n);
            m.shuffle_heap(&perm).unwrap();
            // CUDD: perm[level] is the variable at that level
            for level in 0..n {
                assert_eq!(m.read_inv_perm(level), perm[level as usize]);
                assert_eq!(m.read_perm(perm[level as usize]), level);
            }
            check_perm(&m, n);
            for (e, &f) in es.iter().zip(&fs) {
                assert_tt(&m, f, n, &e.tt(n), "function after shuffle_heap");
            }
            // canonical under the new order: rebuilding gives the same handle
            for (e, &f) in es.iter().zip(&fs) {
                assert_eq!(
                    e.build(&mut m),
                    f,
                    "n={n} round={round}: rebuild after shuffle"
                );
                assert_eq!(
                    from_tt(&mut m, &e.tt(n), n),
                    f,
                    "n={n} round={round}: from truth table"
                );
            }
            // node walk respects the new order: children are below their parent
            for &f in &fs {
                let f = f.regular();
                if m.is_constant(f) {
                    continue;
                }
                let lvl = m.read_perm(m.node_index(f));
                for c in [m.then_child(f), m.else_child(f)] {
                    if !m.is_constant(c) {
                        assert!(m.read_perm(m.node_index(c)) > lvl);
                    }
                }
            }
            // operations still agree with the oracle
            let a = m.and(fs[0], fs[1]).unwrap();
            let want: Tt = es[0]
                .tt(n)
                .iter()
                .zip(es[1].tt(n))
                .map(|(x, y)| *x && y)
                .collect();
            assert_tt(&m, a, n, &want, "and after shuffle_heap");
            let c = cube_of(&mut m, &[0]);
            let ex = m.exist_abstract(fs[2], c).unwrap();
            let t2 = es[2].tt(n);
            let want: Tt = tt_from_fn(n, |x| t2[(x | 1) as usize] || t2[(x & !1) as usize]);
            assert_tt(&m, ex, n, &want, "exist_abstract after shuffle_heap");
        }
    }
}

#[test]
fn shuffling_back_restores_the_original_handles() {
    let n = 8;
    let mut r = Rng(4242);
    let mut m = manager(n);
    let es: Vec<Expr> = (0..4).map(|_| random_expr(&mut r, n, 6)).collect();
    let fs: Vec<Bdd> = es.iter().map(|e| e.build(&mut m)).collect();
    let sizes: Vec<usize> = fs.iter().map(|&f| m.dag_size(f)).collect();
    m.shuffle_heap(&random_perm(&mut r, n)).unwrap();
    let id: Vec<u32> = (0..n).collect();
    m.shuffle_heap(&id).unwrap();
    for (i, e) in es.iter().enumerate() {
        assert_tt(&m, fs[i], n, &e.tt(n), "after the round trip");
        assert_eq!(
            m.dag_size(fs[i]),
            sizes[i],
            "size under the identity order is canonical"
        );
        assert_eq!(e.build(&mut m), fs[i]);
    }
}

#[test]
fn sift_keeps_functions_and_a_valid_permutation() {
    for n in [4u32, 6, 8] {
        for round in 0..10u64 {
            let mut r = Rng(0x51f7 ^ (u64::from(n) << 24) ^ round);
            let mut m = manager(n);
            let es: Vec<Expr> = (0..3).map(|_| random_expr(&mut r, n, 6)).collect();
            let fs: Vec<Bdd> = es.iter().map(|e| e.build(&mut m)).collect();
            m.garbage_collect();
            let keys = m.keys();
            m.reduce_heap_sift(0).unwrap();
            check_perm(&m, n);
            m.garbage_collect();
            assert!(
                m.keys() <= keys,
                "sifting does not grow the live nodes: {} > {keys}",
                m.keys()
            );
            for (e, &f) in es.iter().zip(&fs) {
                assert_tt(&m, f, n, &e.tt(n), "function after sifting");
                assert_eq!(e.build(&mut m), f, "canonical after sifting");
            }
        }
    }
}

/// OR of x_i & y_i, x before y: 2^(k+1) - 1 nodes. Values of real CUDD 3.0.0 (reference
/// harness, mode `classic`): after one sift the variables alternate, y_i on the even levels.
#[test]
fn sift_on_the_classic_bad_order_equals_cudd() {
    for (k, before, after, perm) in [
        (4u32, 31usize, 9usize, vec![1u32, 3, 5, 7, 0, 2, 4, 6]),
        (6, 127, 13, vec![1, 3, 5, 7, 9, 11, 0, 2, 4, 6, 8, 10]),
    ] {
        let mut m = manager(2 * k);
        let mut f = m.zero();
        m.reference(f);
        for i in 0..k {
            let (x, y) = (m.ith_var(i).unwrap(), m.ith_var(k + i).unwrap());
            let t = m.and(x, y).unwrap();
            m.reference(t);
            let g = m.or(f, t).unwrap();
            m.reference(g);
            m.deref(t);
            m.deref(f);
            f = g;
        }
        assert_eq!(m.dag_size(f), before);
        m.reduce_heap_sift(0).unwrap();
        assert_eq!(m.dag_size(f), after);
        let got: Vec<u32> = (0..2 * k).map(|i| m.read_perm(i)).collect();
        assert_eq!(got, perm);
        let want = |a: u64| (0..k).any(|i| (a >> i) & 1 == 1 && (a >> (k + i)) & 1 == 1);
        let mut r = Rng(3);
        for _ in 0..500 {
            let a = r.next() & ((1 << (2 * k)) - 1);
            assert_eq!(eval(&m, f, a), want(a));
        }
    }
}

#[test]
fn sift_with_min_size_above_the_node_count_does_nothing() {
    let n = 6;
    let mut m = manager(n);
    let f = random_expr(&mut Rng(1), n, 6).build(&mut m);
    let before: Vec<u32> = (0..n).map(|i| m.read_perm(i)).collect();
    let size = m.dag_size(f);
    // Cudd_ReduceHeap returns without reordering when the table is smaller than minsize
    m.reduce_heap_sift(1 << 20).unwrap();
    let after: Vec<u32> = (0..n).map(|i| m.read_perm(i)).collect();
    assert_eq!(before, after);
    assert_eq!(m.dag_size(f), size);
}
