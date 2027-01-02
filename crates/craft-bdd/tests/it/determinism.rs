//! Two managers, one operation sequence: same handles, sizes and counters.
use crate::common::*;
use craft_bdd::{Bdd, Manager, Params};

#[derive(Debug, PartialEq)]
struct Trace {
    handles: Vec<Bdd>,
    sizes: Vec<usize>,
    minterms: Vec<u64>,
    counters: Vec<(u32, u32, usize)>,
    perms: Vec<u32>,
    supports: Vec<Vec<u32>>,
    bools: Vec<bool>,
}

fn sequence(params: Params) -> Trace {
    let n = 12;
    let mut m = Manager::new(params);
    let mut r = Rng(0xdec0de);
    let mut t = Trace {
        handles: vec![],
        sizes: vec![],
        minterms: vec![],
        counters: vec![],
        perms: vec![],
        supports: vec![],
        bools: vec![],
    };
    let mut keep: Vec<Bdd> = Vec::new();
    let note = |m: &mut Manager, t: &mut Trace, f: Bdd| {
        t.handles.push(f);
        t.sizes.push(m.dag_size(f));
        t.minterms.push(m.count_minterm(f, n) as u64);
        t.counters.push((m.keys(), m.dead(), m.node_count()));
    };
    for round in 0..40 {
        let f = random_expr(&mut r, n, 6).build(&mut m);
        let g = random_expr(&mut r, n, 6).build(&mut m);
        note(&mut m, &mut t, f);
        let a = m.and(f, g).unwrap();
        note(&mut m, &mut t, a);
        m.reference(a);
        let x = m.xor(f, g).unwrap();
        note(&mut m, &mut t, x);
        m.reference(x);
        let vars = random_vars(&mut r, n);
        let c = cube_of(&mut m, &vars);
        let e = m.exist_abstract(f, c).unwrap();
        note(&mut m, &mut t, e);
        let u = m.univ_abstract(g, c).unwrap();
        note(&mut m, &mut t, u);
        let rs = m.restrict(f, g).unwrap();
        note(&mut m, &mut t, rs);
        let k = m.constrain(f, g).unwrap();
        note(&mut m, &mut t, k);
        let cp = m.compose(f, g, round % n).unwrap();
        note(&mut m, &mut t, cp);
        t.bools.push(m.leq(a, f));
        t.bools.push(m.leq(f, g));
        t.supports.push(m.support_indices(x));
        keep.push(a);
        keep.push(x);
        m.deref(f);
        m.deref(g);
        if round % 10 == 9 {
            m.garbage_collect();
            t.counters.push((m.keys(), m.dead(), m.node_count()));
        }
        if round == 19 {
            m.reduce_heap_sift(0).unwrap();
            t.perms.extend((0..n).map(|i| m.read_perm(i)));
        }
    }
    let mut perm: Vec<u32> = (0..n).collect();
    perm.rotate_left(5);
    m.shuffle_heap(&perm).unwrap();
    t.perms.extend((0..n).map(|i| m.read_perm(i)));
    for &k in &keep {
        note(&mut m, &mut t, k);
    }
    t
}

#[test]
fn two_managers_give_identical_results() {
    let p = || Params {
        num_vars: 12,
        ..Params::default()
    };
    let (a, b) = (sequence(p()), sequence(p()));
    assert_eq!(a, b);
    assert!(a.handles.len() > 300);
}

#[test]
fn small_tables_force_growth_and_stay_deterministic() {
    // tiny unique and cache tables: resizing and collisions on every run, the same every time
    let p = || Params {
        num_vars: 12,
        unique_slots: 4,
        cache_slots: 4,
        max_memory: 0,
    };
    let (a, b) = (sequence(p()), sequence(p()));
    assert_eq!(a, b);
}

#[test]
fn table_sizes_change_nothing_but_internals() {
    // functions and sizes do not depend on the table sizes; the handles may
    let big = sequence(Params {
        num_vars: 12,
        ..Params::default()
    });
    let small = sequence(Params {
        num_vars: 12,
        unique_slots: 4,
        cache_slots: 4,
        max_memory: 0,
    });
    assert_eq!(big.sizes, small.sizes);
    assert_eq!(big.minterms, small.minterms);
    assert_eq!(big.supports, small.supports);
    assert_eq!(big.bools, small.bools);
    assert_eq!(big.perms, small.perms);
}
