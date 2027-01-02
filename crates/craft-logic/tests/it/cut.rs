//! The cut facility: lists, tables, dominance, limits and the two orders.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test helpers on small fixed inputs"
)]

use super::build::Mod;
use craft_logic::cut::{CutOrder, CutParams, CutStore, enumerate};
use craft_logic::inc::IncAig;
use craft_logic::tt::expand;
use craft_logic::{Kind, LocalLit, Network};

/// The value of `node` when the leaves take the values of the row bits.
fn eval<N: Network>(x: &N, node: u32, leaves: &[u32], row: u32) -> bool {
    if let Some(i) = leaves.iter().position(|&l| l == node) {
        return (row >> i) & 1 == 1;
    }
    if node == 0 {
        return false;
    }
    let g = x.gate_of(node).expect("a leaf or a gate");
    let v = |l: LocalLit| eval(x, l.node(), leaves, row) ^ l.is_compl();
    match g.kind {
        Kind::And => v(g.fanins[0]) & v(g.fanins[1]),
        Kind::Xor => v(g.fanins[0]) ^ v(g.fanins[1]),
    }
}

fn lists(s: &CutStore, n: u32) -> Vec<(Vec<u32>, u64)> {
    s.get(n)
        .unwrap()
        .iter()
        .map(|c| (c.leaves().to_vec(), c.truth()))
        .collect()
}

fn chain() -> IncAig {
    let mut x = IncAig::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let g = x.and(a, b);
    let h = x.and(g, c);
    x.add_output(h);
    x
}

fn reconv() -> IncAig {
    let mut x = IncAig::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let n1 = x.and(a, b);
    let n2 = x.and(a, c);
    let n = x.and(n1, n2);
    x.add_output(n);
    x
}

#[test]
fn expand_matches_the_definition() {
    let mut s = 0x1234_5678_9ABC_DEF1u64;
    let mut rnd = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for _ in 0..400 {
        let n = u8::try_from(1 + rnd() % 6).unwrap();
        let m = u8::try_from(rnd() % (u64::from(n) + 1)).unwrap();
        // m distinct increasing positions below n
        let mut pos: Vec<u8> = (0..n).collect();
        while pos.len() > usize::from(m) {
            let i = (rnd() % pos.len() as u64) as usize;
            pos.remove(i);
        }
        let f = rnd()
            & if m >= 6 {
                u64::MAX
            } else {
                (1u64 << (1u32 << m)) - 1
            };
        let g = expand(f, n, &pos);
        for y in 0..(1u32 << n) {
            let mut x = 0u32;
            for (j, &p) in pos.iter().enumerate() {
                x |= ((y >> p) & 1) << j;
            }
            assert_eq!((g >> y) & 1, (f >> x) & 1, "n={n} pos={pos:?} y={y}");
        }
        if n < 6 {
            assert_eq!(g >> (1u32 << n), 0);
        }
    }
}

#[test]
fn abc_order_lists_the_trivial_cut_then_cuts_by_size() {
    let s = enumerate(&chain(), CutParams::abc_rewrite());
    assert_eq!(lists(&s, 4), vec![(vec![4], 0b10), (vec![1, 2], 0b1000)]);
    assert_eq!(
        lists(&s, 5),
        vec![(vec![5], 0b10), (vec![3, 4], 0b1000), (vec![1, 2, 3], 0x80)]
    );
}

#[test]
fn abc_order_on_a_reconvergent_node() {
    let s = enumerate(&reconv(), CutParams::abc_rewrite());
    assert_eq!(
        lists(&s, 6),
        vec![
            (vec![6], 0b10),
            (vec![4, 5], 0b1000),
            (vec![1, 3, 4], 0x80),
            (vec![1, 2, 5], 0x80),
            (vec![1, 2, 3], 0x80),
        ]
    );
}

#[test]
fn every_table_is_the_function_over_its_leaves() {
    // A small network with XOR and complemented edges.
    let mut m = Mod::new(4);
    let i: Vec<LocalLit> = (0..4).map(|k| m.input(k)).collect();
    let a = m.and(i[0], i[1].not());
    let b = m.xor(a, i[2]);
    let c = m.and(b.not(), i[3]);
    let d = m.and(c, a);
    let e = m.xor(d, b);
    m.add_output(e);
    let x = m.net();
    for params in [
        CutParams::abc_rewrite(),
        CutParams {
            k: 6,
            ..CutParams::abc_rewrite()
        },
        CutParams::mockturtle(),
        CutParams {
            k: 5,
            ..CutParams::mockturtle()
        },
    ] {
        let s = enumerate(&x, params);
        for n in 5..x.num_ids() {
            // an XOR row is a leaf of the cuts of its readers and has none of its own
            for c in s.get(n).unwrap_or_default().iter() {
                assert!(c.num_leaves() <= usize::from(params.k));
                assert!(c.leaves().windows(2).all(|w| w[0] < w[1]));
                for r in 0..(1u32 << c.num_leaves()) {
                    assert_eq!(
                        (c.truth() >> r) & 1 == 1,
                        eval(&x, n, c.leaves(), r),
                        "node {n} cut {:?} row {r} {params:?}",
                        c.leaves()
                    );
                }
            }
        }
    }
}

#[test]
fn no_cut_dominates_another() {
    let mut x = IncAig::new(5);
    let i: Vec<LocalLit> = (0..5).map(|k| x.input(k)).collect();
    let a = x.and(i[0], i[1]);
    let b = x.and(a, i[2]);
    let c = x.and(a, i[3]);
    let d = x.and(b, c);
    let e = x.and(d, i[4]);
    x.add_output(e);
    for params in [CutParams::abc_rewrite(), CutParams::mockturtle()] {
        let s = enumerate(&x, params);
        for n in 6..x.num_nodes() {
            let cs = s.get(n).unwrap();
            for (p, u) in cs.iter().enumerate() {
                for (q, v) in cs.iter().enumerate() {
                    if p != q && !u.is_trivial(n) {
                        assert!(
                            !u.dominates(v),
                            "{:?} dominates {:?}",
                            u.leaves(),
                            v.leaves()
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_limit_stops_the_merging_and_is_counted() {
    let x = reconv();
    let mut p = CutParams::abc_rewrite();
    p.limit = 3;
    let s = enumerate(&x, p);
    // trivial cut + two more, then the limit
    assert_eq!(lists(&s, 6).len(), 3);
    assert_eq!(s.limit_hits(), 1);
    assert_eq!(lists(&s, 6)[1].0, vec![4, 5]);
}

#[test]
fn mockturtle_order_sorts_by_size_newest_first_and_ends_with_the_trivial_cut() {
    let s = enumerate(&reconv(), CutParams::mockturtle());
    let l: Vec<Vec<u32>> = lists(&s, 6).into_iter().map(|(l, _)| l).collect();
    // merge order: (4,5) (4,{1,3}) ({1,2},5) ({1,2},{1,3}); each goes before the cuts of its size
    assert_eq!(
        l,
        vec![
            vec![4, 5],
            vec![1, 3, 4],
            vec![1, 2, 5],
            vec![1, 2, 3],
            vec![6]
        ]
    );
    // the constant has the empty cut there and none in the ABC order
    assert_eq!(s.get(0).unwrap()[0].num_leaves(), 0);
    let a = enumerate(&reconv(), CutParams::abc_rewrite());
    assert!(a.get(0).is_none());
    assert_eq!(CutParams::mockturtle().order, CutOrder::Mockturtle);
}

#[test]
fn stale_cuts_stay_until_forgotten_and_recursion_fills_the_fanins() {
    let x = chain();
    let mut s = CutStore::new(CutParams::abc_rewrite());
    for i in 1..=3 {
        s.set_input(i);
    }
    s.compute_recursive(&x, 5);
    assert_eq!(lists(&s, 5).len(), 3);
    assert!(s.get(4).is_some());
    s.forget(4);
    assert!(s.get(4).is_none());
    assert!(s.get(5).is_some());
}

/// A sparse store gives the cuts of a dense one, keeps sets only for the nodes it computes, and
/// forgets and measures like it.
#[test]
fn a_sparse_store_gives_the_cuts_of_a_dense_one_and_keeps_only_its_nodes() {
    let x = reconv();
    let params = CutParams::mockturtle();
    let mut dense = CutStore::new(params);
    let mut sparse = CutStore::sparse(params);
    for s in [&mut dense, &mut sparse] {
        s.set_constant(0);
        for i in 1..=3 {
            s.set_input(i);
        }
        s.compute_recursive(&x, 6);
    }
    for n in 0..=6 {
        assert_eq!(
            dense.get(n).map(|c| c.to_vec()),
            sparse.get(n).map(|c| c.to_vec()),
            "{n}"
        );
    }
    assert!(sparse.get(100).is_none());
    sparse.forget(6);
    assert!(sparse.get(6).is_none());
    assert!(sparse.get(5).is_some());
    // The sets of a node far from the others cost the set, not the table up to its number.
    let mut far = CutStore::sparse(params);
    far.set_input(1_000_000);
    assert!(far.footprint().cap < 4096);
    let mut wide = CutStore::new(params);
    wide.set_input(1_000_000);
    assert!(wide.footprint().cap > 1_000_000);
}

#[test]
fn a_merged_cut_that_contains_a_smaller_cut_is_dropped() {
    let mut x = IncAig::new(3);
    let (p, q, r) = (x.input(0), x.input(1), x.input(2));
    let a = x.and(p, q);
    let b = x.and(a, r);
    let z = x.and(a, b);
    x.add_output(z);
    let s = enumerate(&x, CutParams::abc_rewrite());
    // {1,2,3,4} (a with its own cone and b with 3) contains {3,4}
    let l: Vec<Vec<u32>> = lists(&s, 6).into_iter().map(|(l, _)| l).collect();
    assert_eq!(
        l,
        vec![
            vec![6],
            vec![4, 5],
            vec![3, 4],
            vec![1, 2, 5],
            vec![1, 2, 3]
        ]
    );
}

#[test]
fn random_networks_have_irredundant_cuts_with_exact_tables() {
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for round in 0..6 {
        let n = 6u32;
        let mut m = Mod::new(n);
        let mut lits: Vec<LocalLit> = (0..n).map(|i| m.input(i)).collect();
        for _ in 0..40 {
            let a = lits[(rnd() % lits.len() as u64) as usize].not_if(rnd() & 1 == 1);
            let b = lits[(rnd() % lits.len() as u64) as usize].not_if(rnd() & 1 == 1);
            let g = if rnd() % 4 == 0 {
                m.xor(a, b)
            } else {
                m.and(a, b)
            };
            lits.push(g);
        }
        let x = m.net();
        for k in [3u8, 4, 6] {
            for order in [CutOrder::Abc, CutOrder::Mockturtle] {
                let st = enumerate(
                    &x,
                    CutParams {
                        k,
                        limit: 250,
                        order,
                    },
                );
                for node in 1 + n..x.num_ids() {
                    let Some(cs) = st.get(node) else { continue };
                    for (i, u) in cs.iter().enumerate() {
                        for r in 0..(1u32 << u.num_leaves()) {
                            assert_eq!(
                                (u.truth() >> r) & 1 == 1,
                                eval(&x, node, u.leaves(), r),
                                "round {round} k {k} node {node}"
                            );
                        }
                        for (j, v) in cs.iter().enumerate() {
                            if i != j && !u.is_trivial(node) {
                                assert!(!u.dominates(v), "round {round} k {k} node {node}");
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A random network of `gates` gates over `inputs` inputs, the same on every run.
fn random_net(inputs: u32, gates: u32) -> impl craft_logic::Storage {
    let mut s = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut m = Mod::new(inputs);
    let mut lits: Vec<LocalLit> = (0..inputs).map(|i| m.input(i)).collect();
    for _ in 0..gates {
        // the fanins come from the last 24 literals, so the cones overlap and the cut sets are large
        let lo = lits.len().saturating_sub(24);
        let pick = |r: u64| lo + (r % (lits.len() - lo) as u64) as usize;
        let a = lits[pick(rnd())].not_if(rnd() & 1 == 1);
        let b = lits[pick(rnd())].not_if(rnd() & 1 == 1);
        let g = m.and(a, b);
        lits.push(g);
    }
    m.net()
}

#[test]
fn a_cut_of_the_dense_store_of_four_leaves_takes_20_bytes() {
    let x = random_net(12, 600);
    let st = enumerate(&x, CutParams::abc_rewrite());
    let (mut cuts, mut sets) = (0u64, 0u64);
    for n in 0..x.num_ids() {
        if let Some(c) = st.get(n) {
            cuts += c.len() as u64;
            sets += 1;
        }
    }
    // the sets must be the many cuts of a real cone, or the bound below says nothing
    assert!(cuts > 8 * sets, "{cuts} cuts in {sets} sets");
    let fp = st.footprint();
    // the table of the sets (one 16-byte slot for each id) and 20 bytes for each cut
    let bound = cuts * 20 + u64::from(x.num_ids()) * 16;
    assert!(
        fp.used <= bound,
        "{} bytes for {cuts} cuts in {sets} sets, bound {bound}",
        fp.used
    );
}
