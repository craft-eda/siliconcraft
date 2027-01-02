//! Equal functions give equal handles.
use crate::common::*;
use craft_bdd::Manager;
use std::collections::HashMap;

#[test]
fn same_truth_table_same_handle() {
    // 3 variables: 256 functions; thousands of random formulas hit many of them repeatedly
    let n = 3;
    let mut m = manager(n);
    let mut r = Rng(0xc0ffee);
    let mut seen: HashMap<Tt, craft_bdd::Bdd> = HashMap::new();
    for _ in 0..3000 {
        let e = random_expr(&mut r, n, 5);
        let b = e.build(&mut m);
        let t = e.tt(n);
        match seen.get(&t) {
            Some(&old) => assert_eq!(old, b, "two formulas with one truth table, two handles"),
            None => {
                seen.insert(t, b);
            }
        }
    }
    let handles: std::collections::HashSet<_> = seen.values().copied().collect();
    assert_eq!(
        handles.len(),
        seen.len(),
        "different functions share a handle"
    );
    assert!(
        seen.len() > 60,
        "the generator covers too few functions: {}",
        seen.len()
    );
}

#[test]
fn rebuilding_from_the_truth_table_gives_the_same_handle() {
    for n in 1..=8u32 {
        let mut m = manager(n);
        for round in 0..30u64 {
            let mut r = Rng(0xabcd ^ (u64::from(n) << 20) ^ round);
            let e = random_expr(&mut r, n, 5);
            let f = e.build(&mut m);
            let g = from_tt(&mut m, &e.tt(n), n);
            assert_eq!(f, g, "n={n} round={round}");
        }
    }
}

#[test]
fn algebraic_identities_give_equal_handles() {
    for n in 2..=8u32 {
        for round in 0..30u64 {
            let mut r = Rng(0x1234 ^ (u64::from(n) << 20) ^ round);
            let mut m = manager(n);
            let f = random_expr(&mut r, n, 4).build(&mut m);
            let g = random_expr(&mut r, n, 4).build(&mut m);
            let h = random_expr(&mut r, n, 4).build(&mut m);
            let (nf, ng) = (Manager::not(f), Manager::not(g));
            // De Morgan
            let a = m.and(nf, ng).unwrap();
            assert_eq!(m.or(f, g).unwrap(), Manager::not(a));
            // xor as sum of products, xnor as complement
            let p = m.and(f, ng).unwrap();
            m.reference(p);
            let q = m.and(nf, g).unwrap();
            m.reference(q);
            assert_eq!(m.xor(f, g).unwrap(), m.or(p, q).unwrap());
            assert_eq!(m.xnor(f, g).unwrap(), Manager::not(m.xor(f, g).unwrap()));
            // ite as and/or
            let fg = m.and(f, g).unwrap();
            m.reference(fg);
            let nfh = m.and(nf, h).unwrap();
            m.reference(nfh);
            assert_eq!(m.ite(f, g, h).unwrap(), m.or(fg, nfh).unwrap());
            // commutativity and associativity
            assert_eq!(m.and(f, g).unwrap(), m.and(g, f).unwrap());
            let gh = m.and(g, h).unwrap();
            m.reference(gh);
            let fg_h = m.and(fg, h).unwrap();
            m.reference(fg_h);
            assert_eq!(fg_h, m.and(f, gh).unwrap());
            // ite normalisation: ite(!f, g, h) == ite(f, h, g)
            assert_eq!(m.ite(nf, g, h).unwrap(), m.ite(f, h, g).unwrap());
            // absorption
            let o = m.or(f, g).unwrap();
            assert_eq!(m.and(f, o).unwrap(), f);
        }
    }
}

#[test]
fn abstraction_and_cofactor_are_canonical() {
    let n = 6;
    let mut m = manager(n);
    let mut r = Rng(77);
    for _ in 0..40 {
        let f = random_expr(&mut r, n, 5).build(&mut m);
        let v = r.below(6) as u32;
        let x = m.ith_var(v).unwrap();
        let (one, zero) = (m.one(), m.zero());
        let hi = m.compose(f, one, v).unwrap();
        m.reference(hi);
        let lo = m.compose(f, zero, v).unwrap();
        m.reference(lo);
        // exists x. f == f|x + f|!x
        let c = cube_of(&mut m, &[v]);
        let ex = m.exist_abstract(f, c).unwrap();
        assert_eq!(ex, m.or(hi, lo).unwrap());
        // Shannon expansion
        assert_eq!(m.ite(x, hi, lo).unwrap(), f);
        let k = m.cofactor(f, x).unwrap();
        assert_eq!(k, hi);
        let nx = Manager::not(x);
        assert_eq!(m.cofactor(f, nx).unwrap(), lo);
    }
}
