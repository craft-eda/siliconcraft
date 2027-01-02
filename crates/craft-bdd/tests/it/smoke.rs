//! Smoke tests of the build: connectives on three variables and a sift that keeps the function.

#![allow(clippy::unwrap_used)]

use craft_bdd::{Bdd, Manager, Params};

/// The truth table of `f` over `n` variables, by walking the diagram.
fn table(m: &Manager, f: Bdd, n: u32) -> Vec<bool> {
    (0..1u32 << n)
        .map(|row| {
            let mut cur = f;
            loop {
                if m.is_constant(cur) {
                    return cur == m.one();
                }
                let var = m.node_index(cur);
                let reg = cur.regular();
                let next = if row >> var & 1 == 1 {
                    m.then_child(reg)
                } else {
                    m.else_child(reg)
                };
                cur = if cur.is_complement() {
                    Manager::not(next)
                } else {
                    next
                };
            }
        })
        .collect()
}

#[test]
fn and_or_xor_on_three_vars() {
    let mut m = Manager::new(Params {
        num_vars: 3,
        ..Params::default()
    });
    let v: Vec<Bdd> = (0..3).map(|i| m.ith_var(i).unwrap()).collect();
    let and = m.and(v[0], v[1]).unwrap();
    let or = m.or(and, v[2]).unwrap();
    let xor = m.xor(or, v[0]).unwrap();
    let exp_and: Vec<bool> = (0..8u32).map(|r| r & 1 == 1 && r & 2 == 2).collect();
    assert_eq!(table(&m, and, 3), exp_and);
    let exp_or: Vec<bool> = (0..8u32)
        .map(|r| (r & 1 == 1 && r & 2 == 2) || r & 4 == 4)
        .collect();
    assert_eq!(table(&m, or, 3), exp_or);
    let expected_x: Vec<bool> = exp_or
        .iter()
        .enumerate()
        .map(|(r, b)| b ^ (r & 1 == 1))
        .collect();
    assert_eq!(table(&m, xor, 3), expected_x);
    // ite and compose agree with the connectives.
    let ite = m.ite(v[0], v[1], v[2]).unwrap();
    let exp_ite: Vec<bool> = (0..8u32)
        .map(|r| if r & 1 == 1 { r & 2 == 2 } else { r & 4 == 4 })
        .collect();
    assert_eq!(table(&m, ite, 3), exp_ite);
    assert!(m.leq(and, or));
    assert!(!m.leq(or, and));
}

#[test]
fn sift_keeps_the_function() {
    // (x0 & x3) | (x1 & x4) | (x2 & x5): a bad order for sifting to improve.
    let mut m = Manager::new(Params {
        num_vars: 6,
        ..Params::default()
    });
    let v: Vec<Bdd> = (0..6).map(|i| m.ith_var(i).unwrap()).collect();
    let mut f = m.zero();
    for i in 0..3 {
        let p = m.and(v[i], v[i + 3]).unwrap();
        f = m.or(f, p).unwrap();
    }
    m.reference(f);
    let before = table(&m, f, 6);
    let size_before = m.dag_size(f);
    m.reduce_heap_sift(0).unwrap();
    assert_eq!(table(&m, f, 6), before);
    assert!(m.dag_size(f) <= size_before);
    // The permutation is still a permutation.
    let mut seen: Vec<u32> = (0..6).map(|l| m.read_inv_perm(l)).collect();
    seen.sort_unstable();
    assert_eq!(seen, (0..6).collect::<Vec<u32>>());
    m.deref(f);
    m.garbage_collect();
}

#[test]
fn limit_fails_and_manager_stays_usable() {
    use craft_bdd::Error;
    // As in CUDD, maxLive is checked only when the free list is empty and a chunk of nodes
    // is needed, so the failure comes after the first chunk is used up.
    let mut m = Manager::new(Params {
        num_vars: 20,
        ..Params::default()
    });
    let v: Vec<Bdd> = (0..20).map(|i| m.ith_var(i).unwrap()).collect();
    let base = m.node_count();
    m.set_max_live(1);
    let mut failed = false;
    let mut held = Vec::new();
    'outer: for a in 0..20 {
        for b in a + 1..20 {
            for c in b + 1..20 {
                let ab = m.xor(v[a], v[b]).unwrap();
                m.reference(ab);
                let x = m.xor(ab, v[c]);
                m.deref(ab);
                match x {
                    Err(Error::TooManyNodes) => {
                        failed = true;
                        break 'outer;
                    }
                    Ok(x) => {
                        m.reference(x);
                        held.push(x);
                    }
                    Err(e) => panic!("{e:?}"),
                }
            }
        }
    }
    assert!(failed);
    m.set_max_live(u32::MAX);
    for x in held {
        m.deref(x);
    }
    let p = m.and(v[0], v[1]).unwrap();
    m.reference(p);
    assert!(m.node_count() > base);
    m.deref(p);
    m.garbage_collect();
    assert_eq!(m.node_count(), base);
}

/// Builds the function with the 32-bit truth table `tt` over 5 variables as a sum of minterms.
fn from_table(m: &mut Manager, v: &[Bdd], tt: u32) -> Bdd {
    let mut f = m.zero();
    for row in 0..32u32 {
        if tt >> row & 1 == 1 {
            let phase: Vec<bool> = (0..5).map(|i| row >> i & 1 == 1).collect();
            let cube = m.compute_cube(v, Some(&phase)).unwrap();
            f = m.or(f, cube).unwrap();
        }
    }
    f
}

#[test]
fn quantifiers_cofactors_and_compose_match_truth_tables() {
    let mut m = Manager::new(Params {
        num_vars: 5,
        ..Params::default()
    });
    let v: Vec<Bdd> = (0..5).map(|i| m.ith_var(i).unwrap()).collect();
    let mut seed = 0x1234_5678_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for round in 0..40 {
        let (ft, gt) = (next(), next() | 1);
        let f = from_table(&mut m, &v, ft);
        m.reference(f);
        let g = from_table(&mut m, &v, gt);
        m.reference(g);
        if round % 3 == 0 {
            m.reduce_heap_sift(0).unwrap();
        }
        assert_eq!(
            table(&m, f, 5)
                .iter()
                .enumerate()
                .fold(0u32, |a, (r, b)| a | u32::from(*b) << r),
            ft
        );
        let cube = m.compute_cube(&v[1..3], None).unwrap();
        let ex = m.exist_abstract(f, cube).unwrap();
        let un = m.univ_abstract(f, cube).unwrap();
        for row in 0..32u32 {
            let rows: Vec<u32> = (0..4u32).map(|k| (row & !6) | (k << 1)).collect();
            let any = rows.iter().any(|r| ft >> r & 1 == 1);
            let all = rows.iter().all(|r| ft >> r & 1 == 1);
            assert_eq!(table(&m, ex, 5)[row as usize], any);
            assert_eq!(table(&m, un, 5)[row as usize], all);
        }
        // constrain and restrict agree with f on the care set g.
        let co = m.constrain(f, g).unwrap();
        let re = m.restrict(f, g).unwrap();
        for row in 0..32usize {
            if gt >> row & 1 == 1 {
                assert_eq!(table(&m, co, 5)[row], ft >> row & 1 == 1);
                assert_eq!(table(&m, re, 5)[row], ft >> row & 1 == 1);
            }
        }
        // compose x2 := g.
        let cm = m.compose(f, g, 2).unwrap();
        for row in 0..32u32 {
            let gv = gt >> row & 1;
            let r2 = (row & !4) | (gv << 2);
            assert_eq!(table(&m, cm, 5)[row as usize], ft >> r2 & 1 == 1);
        }
        // cofactor with the cube x0 & !x3.
        let lit = m.compute_cube(&[v[0], v[3]], Some(&[true, false])).unwrap();
        let cf = m.cofactor(f, lit).unwrap();
        for row in 0..32u32 {
            let r2 = (row | 1) & !8;
            assert_eq!(table(&m, cf, 5)[row as usize], ft >> r2 & 1 == 1);
        }
        m.deref(f);
        m.deref(g);
    }
    let order: Vec<u32> = (0..5).rev().collect();
    m.shuffle_heap(&order).unwrap();
    assert_eq!(m.read_inv_perm(0), 4);
    assert_eq!(m.count_minterm(m.one(), 5), 32.0);
}
