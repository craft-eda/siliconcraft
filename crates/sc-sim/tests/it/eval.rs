//! Hand cases: each primitive, the indexing of a truth table, one level after the other.

use sc_sim::{BuildError, Builder, Edge, Graph, Id, MAX_TABLE_INPUTS, Values};

use crate::common::{Spec, build, check_lanes, run};

#[test]
fn each_primitive_with_each_complement_matches_direct_evaluation() {
    for (ia, ib, ic) in (0..8).map(|m| (m & 1 == 1, m & 2 == 2, m & 4 == 4)) {
        let specs = vec![
            Spec::Input,
            Spec::Input,
            Spec::Input,
            Spec::And((0, ia), (1, ib)),
            Spec::Xor((0, ia), (1, ib)),
            Spec::Mux((0, ic), (1, ia), (2, ib)),
            Spec::Zero,
        ];
        let (g, ids, vals, rows) = run(&specs, 2, 5);
        check_lanes(&specs, &g, &ids, &vals, &rows);
    }
}

#[test]
fn a_truth_table_is_indexed_by_input_i_at_bit_i_of_the_minterm() {
    // Lane m of the inputs holds minterm m (input i is bit i of m), so lane m of the output
    // must be bit m of the table.
    for k in 0..=MAX_TABLE_INPUTS {
        let tt: u64 = 0xA5C3_9E71_0F2D_B684 ^ (k as u64 * 0x1111_1111_1111_1111);
        let mut specs: Vec<Spec> = (0..k).map(|_| Spec::Input).collect();
        specs.push(Spec::Table(tt, (0..k).map(|i| (i, false)).collect()));
        let (g, ids) = build(&specs);
        let mut vals = Values::new(&g, 1).unwrap();
        for i in 0..k {
            let mut row = 0u64;
            for m in 0..64usize {
                row |= u64::from(m >> i & 1 == 1) << m;
            }
            vals.row_mut(g.slot(ids[i]))[0] = row;
        }
        g.evaluate(&mut vals);
        let out = vals.row(g.slot(ids[k]))[0];
        let mask = if k == 6 {
            u64::MAX
        } else {
            (1u64 << (1 << k)) - 1
        };
        for m in 0..(1usize << k) {
            assert_eq!(out >> m & 1, tt >> m & 1, "k {k} minterm {m}");
        }
        // Lanes above the 2^k minterms repeat them: the high inputs are 0 there.
        assert_eq!(out & mask, tt & mask, "k {k}");
    }
}

#[test]
fn a_table_of_two_inputs_is_not_symmetric() {
    // 0b0100: output 1 only for input 1 = 1 and input 0 = 0 (minterm 2).
    let specs = vec![
        Spec::Input,
        Spec::Input,
        Spec::Table(0b0100, vec![(0, false), (1, false)]),
    ];
    let (g, ids) = build(&specs);
    let mut vals = Values::new(&g, 1).unwrap();
    vals.row_mut(g.slot(ids[0]))[0] = 0b1010;
    vals.row_mut(g.slot(ids[1]))[0] = 0b1100;
    g.evaluate(&mut vals);
    assert_eq!(vals.row(g.slot(ids[2]))[0] & 0xF, 0b0100);
}

#[test]
fn a_node_reads_the_level_before_it_and_the_levels_come_in_order() {
    // A chain: each level reads the one before. Evaluated out of order the end is wrong.
    let mut specs = vec![Spec::Input];
    for i in 0..40 {
        specs.push(Spec::Xor((i, i % 3 == 0), (0, false)));
    }
    let (g, ids, vals, rows) = run(&specs, 3, 9);
    assert_eq!(g.depth(), 41);
    check_lanes(&specs, &g, &ids, &vals, &rows);
}

#[test]
fn nodes_added_in_a_scrambled_depth_order_get_levels_by_their_fanins() {
    // Deep nodes are added before shallow ones that do not depend on them.
    let specs = vec![
        Spec::Input,
        Spec::And((0, false), (0, true)),
        Spec::Xor((1, false), (0, false)),
        Spec::Xor((2, false), (0, true)),
        Spec::Xor((0, false), (0, true)),
        Spec::And((3, false), (4, false)),
    ];
    let (g, ids, vals, rows) = run(&specs, 1, 3);
    assert_eq!(g.depth(), 5);
    assert_eq!(g.width(1), 2);
    check_lanes(&specs, &g, &ids, &vals, &rows);
}

#[test]
fn refusals() {
    let mut b = Builder::new();
    let a = b.input().unwrap();
    let e = Edge::new(a, false);
    assert_eq!(
        b.table(0, &[e; 7]),
        Err(BuildError::TooManyInputs(7)),
        "a table has at most 6 inputs"
    );
    let mut other = Builder::new();
    other.input().unwrap();
    let c = other.and(e, e).unwrap();
    let missing = Edge::new(c, false);
    assert_eq!(b.and(e, missing), Err(BuildError::UnknownFanin(c)));
    let g = Builder::new().build();
    assert!(g.is_empty());
    // No words: rows of no words, and an evaluation that does nothing.
    let g = b.build();
    let mut none = Values::new(&g, 0).unwrap();
    assert_eq!((none.rows(), none.row(0).len()), (1, 0));
    g.evaluate(&mut none);
}

#[test]
fn the_edge_keeps_node_and_complement() {
    let mut b = Builder::new();
    let a = b.input().unwrap();
    let e = Edge::new(a, true);
    assert_eq!((e.id(), e.inv()), (a, true));
    assert!(!Edge::new(a, false).inv());
}

#[test]
fn every_table_of_one_to_three_inputs_is_exact() {
    for k in 1..=3usize {
        for tt in 0..(1u64 << (1 << k)) {
            let mut specs: Vec<Spec> = (0..k).map(|_| Spec::Input).collect();
            specs.push(Spec::Table(tt, (0..k).map(|i| (i, i == 1)).collect()));
            let (g, ids, vals, rows) = run(&specs, 1, tt);
            check_lanes(&specs, &g, &ids, &vals, &rows);
        }
    }
}

#[test]
fn a_placed_graph_refuses_a_fanin_that_is_not_on_an_earlier_level() {
    use sc_sim::Spec;
    let at = |slot: usize| Edge::new(Id::of_slot(slot), false);
    // Level 0: slots 0 and 1; level 1: slots 2 and 3. Slot 3 reads slot 2 on its own level.
    let same = |s: usize| match s {
        0 | 1 => Spec::Input,
        2 => Spec::And(at(0), at(1)),
        _ => Spec::And(at(2), at(0)),
    };
    assert_eq!(
        Graph::placed(&[2, 2], same).err(),
        Some(BuildError::NotBefore(3))
    );
    // A node on level 0 that reads anything is refused.
    let low = |s: usize| match s {
        0 => Spec::Input,
        _ => Spec::And(at(0), at(0)),
    };
    assert_eq!(
        Graph::placed(&[2], low).err(),
        Some(BuildError::NotBefore(1))
    );
    // A node that reads a later level.
    let later = |s: usize| match s {
        0 => Spec::Input,
        1 => Spec::And(at(2), at(0)),
        _ => Spec::And(at(0), at(0)),
    };
    assert_eq!(
        Graph::placed(&[1, 1, 1], later).err(),
        Some(BuildError::NotBefore(1))
    );
    // The lowest slot is reported, whatever chunk it is in.
    let late = |s: usize| match s {
        0 => Spec::Input,
        s if s == 9000 || s == 12_000 => Spec::And(at(s), at(0)),
        _ => Spec::And(at(0), at(0)),
    };
    assert_eq!(
        Graph::placed(&[1, 15_000], late).err(),
        Some(BuildError::NotBefore(9000))
    );
    // Ordered: a node may read any node before it, not itself or a later one.
    let ok = |s: usize| match s {
        0 => Spec::Input,
        s => Spec::Xor(at(s - 1), at(0)),
    };
    assert!(Graph::ordered(50, ok).is_ok());
    let selfish = |s: usize| match s {
        0 => Spec::Input,
        3 => Spec::Xor(at(3), at(0)),
        s => Spec::Xor(at(s - 1), at(0)),
    };
    assert_eq!(
        Graph::ordered(50, selfish).err(),
        Some(BuildError::NotBefore(3))
    );
    assert_eq!(Graph::placed(&[], ok).map(|g| g.len()), Ok(0));
}

#[test]
fn evaluating_the_slots_of_a_cone_equals_a_full_evaluation_after_an_input_changes() {
    use crate::common::{Mode, Rng, build_mode, inputs_of, random_graph};
    let mut rng = Rng(77);
    for case in 0..40 {
        let specs = random_graph(&mut rng, 5, 50, case % 2 == 0);
        for mode in [Mode::Placed, Mode::Ordered] {
            let (g, ids) = build_mode(&specs, mode);
            let mut vals = Values::new(&g, 3).unwrap();
            for (i, s) in specs.iter().enumerate() {
                if matches!(s, Spec::Input) {
                    for w in vals.row_mut(g.slot(ids[i])) {
                        *w = rng.next();
                    }
                }
            }
            g.evaluate(&mut vals);
            // Change the first input; the cone is every node that reads it, transitively.
            let first = specs.iter().position(|s| matches!(s, Spec::Input)).unwrap();
            assert!(inputs_of(&specs) > 0);
            for w in vals.row_mut(g.slot(ids[first])) {
                *w = rng.next();
            }
            let mut dirty = vec![false; specs.len()];
            dirty[first] = true;
            for (i, s) in specs.iter().enumerate() {
                let fan: Vec<usize> = match s {
                    Spec::And(a, b) | Spec::Xor(a, b) => vec![a.0, b.0],
                    Spec::Mux(a, b, c) => vec![a.0, b.0, c.0],
                    Spec::Table(_, f) => f.iter().map(|x| x.0).collect(),
                    _ => vec![],
                };
                if fan.iter().any(|&f| dirty[f]) {
                    dirty[i] = true;
                }
            }
            let mut slots: Vec<usize> = (0..specs.len())
                .filter(|&i| dirty[i] && i != first)
                .map(|i| g.slot(ids[i]))
                .collect();
            slots.sort_unstable();
            let mut full = vals.clone();
            g.evaluate(&mut full);
            g.evaluate_slots(&mut vals, &slots);
            assert_eq!(vals, full, "case {case} {mode:?}");
        }
    }
}

#[test]
#[should_panic(expected = "slots must ascend")]
fn slots_out_of_order_are_refused() {
    let specs = vec![Spec::Input, Spec::Input, Spec::And((0, false), (1, false))];
    let (g, _) = build(&specs);
    let mut vals = Values::new(&g, 1).unwrap();
    g.evaluate_slots(&mut vals, &[2, 1]);
}

#[test]
fn a_levelled_graph_has_the_values_of_the_ordered_one_at_any_thread_count() {
    use crate::common::{Rng, random_graph};
    use sc_kernel::run_at;
    let mut rng = Rng(91);
    for case in 0..30 {
        let specs = random_graph(&mut rng, 6, 80 + case, case % 2 == 0);
        let e = |f: &(usize, bool)| Edge::new(Id::of_slot(f.0), f.1);
        let spec = |i: usize| match &specs[i] {
            Spec::Input => sc_sim::Spec::Input,
            Spec::Zero => sc_sim::Spec::Zero,
            Spec::And(a, b) => sc_sim::Spec::And(e(a), e(b)),
            Spec::Xor(a, b) => sc_sim::Spec::Xor(e(a), e(b)),
            Spec::Mux(a, b, c) => sc_sim::Spec::Mux(e(a), e(b), e(c)),
            Spec::Table(tt, f) => {
                let f: Vec<Edge> = f.iter().map(e).collect();
                sc_sim::Spec::table(*tt, &f)
            }
        };
        let ordered = Graph::ordered(specs.len(), spec).unwrap();
        let (lev, slot) = Graph::levelled(specs.len(), spec).unwrap();
        let fill = |g: &Graph, at: &dyn Fn(usize) -> usize| {
            let mut v = Values::new(g, 3).unwrap();
            let mut r = Rng(5);
            for (i, s) in specs.iter().enumerate() {
                if matches!(s, Spec::Input) {
                    for w in v.row_mut(at(i)) {
                        *w = r.next();
                    }
                }
            }
            g.evaluate(&mut v);
            v
        };
        let want = fill(&ordered, &|i| i);
        for t in [1, 8] {
            let got = run_at(t, || fill(&lev, &|i| slot[i] as usize)).unwrap();
            for i in 0..specs.len() {
                assert_eq!(
                    got.row(slot[i] as usize),
                    want.row(i),
                    "case {case} node {i}"
                );
            }
        }
    }
    let selfish = |i: usize| {
        sc_sim::Spec::And(
            Edge::new(Id::of_slot(i), false),
            Edge::new(Id::of_slot(0), false),
        )
    };
    assert_eq!(
        Graph::levelled(3, selfish).err(),
        Some(BuildError::NotBefore(0))
    );
}
