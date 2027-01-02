//! Exact XAG synthesis against a brute force over circuits, and the window gain.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c, d are circuit inputs"
)]

use std::collections::{BTreeMap, BTreeSet, HashSet};

use craft_bit::{BitIr, Lit};
use craft_kernel::{Job, determinism_check};
use sc_synth::exact::windows::{Known, WindowOpts, analyse, cone_size, sample_roots};
use sc_synth::exact::{
    Breaks, ExactOpts, Optimum, Verdict, class_of, has_circuit, input_table, optimum, reduce,
    row_mask,
};

/// The least gate count of every function reachable with at most `max` gates over `n` inputs,
/// by breadth-first search over the sets of gate tables (normalised: row 0 clear). Every gate
/// is the AND of two signals with any complements, or their XOR. Independent of the SAT code.
fn brute(n: u8, max: u32) -> BTreeMap<u64, u32> {
    let m = row_mask(n);
    let norm = |t: u64| if t & 1 == 1 { !t & m } else { t };
    let mut cost: BTreeMap<u64, u32> = BTreeMap::new();
    cost.insert(0, 0);
    let inputs: Vec<u64> = (0..n).map(|i| input_table(i, n)).collect();
    for &i in &inputs {
        cost.insert(i, 0);
    }
    let mut frontier: HashSet<Vec<u64>> = HashSet::new();
    frontier.insert(Vec::new());
    for g in 1..=max {
        let mut next: HashSet<Vec<u64>> = HashSet::new();
        for state in &frontier {
            let sigs: Vec<u64> = inputs.iter().chain(state.iter()).copied().collect();
            for x in 0..sigs.len() {
                for y in x + 1..sigs.len() {
                    let (a, b) = (sigs[x], sigs[y]);
                    for t in [a & b, !a & b & m, a & !b & m, !a & !b & m, a ^ b] {
                        let t = norm(t);
                        if sigs.contains(&t) || t == 0 {
                            continue;
                        }
                        let mut s = state.clone();
                        s.push(t);
                        s.sort_unstable();
                        cost.entry(t).or_insert(g);
                        next.insert(s);
                    }
                }
            }
        }
        frontier = next;
    }
    cost
}

fn job() -> Job {
    Job::new(None)
}

fn solve(tt: u64, n: u8, opts: &ExactOpts) -> Optimum {
    optimum(tt, n, opts, &job()).unwrap()
}

#[test]
fn xor2_costs_one_and_xor3_costs_two() {
    let x2 = input_table(0, 2) ^ input_table(1, 2);
    assert_eq!(solve(x2, 2, &ExactOpts::default()).gates(), Some(1));
    let x3 = input_table(0, 3) ^ input_table(1, 3) ^ input_table(2, 3);
    match solve(x3, 3, &ExactOpts::default()) {
        Optimum::Exact { gates, xag } => {
            assert_eq!(gates, 2);
            assert_eq!(xag.eval(), x3);
        }
        o @ Optimum::Open { .. } => panic!("{o:?}"),
    }
}

#[test]
fn all_three_input_functions_have_the_brute_force_optimum() {
    let cost = brute(3, 6);
    assert_eq!(
        cost.len(),
        128,
        "every normal function of 3 inputs is reached"
    );
    for tt in 0..256u64 {
        let m = row_mask(3);
        let norm = if tt & 1 == 1 { !tt & m } else { tt };
        let want = cost[&norm];
        match solve(tt, 3, &ExactOpts::default()) {
            Optimum::Exact { gates, xag } => {
                assert_eq!(gates, want, "table {tt:#04x}");
                let (r, k) = reduce(tt, 3);
                assert_eq!(xag.n, k);
                assert_eq!(xag.eval(), r, "table {tt:#04x}");
            }
            o @ Optimum::Open { .. } => panic!("table {tt:#04x}: {o:?}"),
        }
    }
}

fn without(f: impl Fn(&mut Breaks)) -> ExactOpts {
    let mut b = Breaks::all();
    f(&mut b);
    ExactOpts {
        breaks: b,
        ..ExactOpts::default()
    }
}

#[test]
fn each_symmetry_break_removed_alone_gives_the_same_optima() {
    let cost = brute(3, 6);
    let families: [(&str, ExactOpts); 5] = [
        ("inputs_used", without(|b| b.inputs_used = false)),
        ("all_used", without(|b| b.all_used = false)),
        ("colex", without(|b| b.colex = false)),
        ("reapply", without(|b| b.reapply = false)),
        (
            "none",
            ExactOpts {
                breaks: Breaks::none(),
                ..ExactOpts::default()
            },
        ),
    ];
    for (name, opts) in &families {
        for tt in 0..256u64 {
            let m = row_mask(3);
            let norm = if tt & 1 == 1 { !tt & m } else { tt };
            assert_eq!(
                solve(tt, 3, opts).gates(),
                Some(cost[&norm]),
                "{name}: table {tt:#04x}"
            );
        }
    }
}

#[test]
fn a_break_that_cuts_a_solution_is_caught_by_the_brute_force() {
    // (a & b) ^ (c & d): three gates as a tree, and no chain of three or four.
    let (a, b, c, d) = (
        input_table(0, 4),
        input_table(1, 4),
        input_table(2, 4),
        input_table(3, 4),
    );
    let tt = (a & b) ^ (c & d);
    assert_eq!(solve(tt, 4, &ExactOpts::default()).gates(), Some(3));
    let unsound = without(|b| b.force_chain = true);
    let got = solve(tt, 4, &unsound).gates();
    assert_ne!(got, Some(3), "the unsound break must change the answer");
    assert_eq!(brute(4, 3).get(&tt), Some(&3));
}

#[test]
fn four_input_classes_up_to_four_gates_match_the_brute_force() {
    let cost = brute(4, 4);
    let m = row_mask(4);
    let mut classes: BTreeSet<(u8, u64)> = BTreeSet::new();
    for tt in 0..=m {
        let c = class_of(tt, 4);
        classes.insert((c.k, c.tt));
    }
    let mut checked = 0;
    for &(k, tt) in &classes {
        let norm = if tt & 1 == 1 { !tt & row_mask(k) } else { tt };
        // The brute force is over 4 inputs; a function of fewer inputs is the same function
        // with unused inputs, so look it up over the first `k` inputs padded to 4.
        let mut full = 0u64;
        for r in 0..16u32 {
            full |= ((norm >> (r & ((1 << k) - 1))) & 1) << r;
        }
        let want = cost.get(&full).copied();
        let got = solve(tt, k, &ExactOpts::default());
        match want {
            Some(w) => assert_eq!(got.gates(), Some(w), "class {k}/{tt:#06x}"),
            None => assert!(got.lower() >= 5, "class {k}/{tt:#06x}: {got:?}"),
        }
        checked += 1;
    }
    assert_eq!(checked, classes.len());
    // 222 NPN classes of four variables; the support splits them: 2 + 1 + 2 + 10 + 208 is
    // not it (the classes of 0 and 1 inputs are one each): constants 1, one input 1, two
    // inputs 2, three inputs 6, four inputs 208 (222 in all, by Harrison 1963).
    assert_eq!(classes.len(), 1 + 1 + 2 + 10 + 208);
}

#[test]
fn a_budget_stop_is_an_interval_and_never_an_optimum() {
    let (a, b, c, d) = (
        input_table(0, 4),
        input_table(1, 4),
        input_table(2, 4),
        input_table(3, 4),
    );
    let tt = (a & b) ^ (c & d);
    let opts = ExactOpts {
        conflicts: 0,
        ..ExactOpts::default()
    };
    match solve(tt, 4, &opts) {
        Optimum::Open { lower } => assert_eq!(lower, 3, "sizes below 3 are refuted by the bound"),
        o @ Optimum::Exact { .. } => panic!("{o:?}"),
    }
    // A size below the optimum is UNSAT with a real budget: the call says so.
    let v = has_circuit(tt, 4, 2, &ExactOpts::default(), &job()).unwrap();
    assert_eq!(v, Verdict::Unsat);
}

#[test]
fn the_class_is_the_same_for_a_negated_and_permuted_function() {
    let (a, b, c) = (input_table(0, 3), input_table(1, 3), input_table(2, 3));
    let m = row_mask(3);
    let f = (a & !b & m) ^ c;
    let g = !((c & !a & m) ^ b) & m;
    assert_eq!(class_of(f, 3), class_of(g, 3));
    assert_eq!(
        solve(f, 3, &ExactOpts::default()).gates(),
        solve(g, 3, &ExactOpts::default()).gates()
    );
}

/// `o0 = (a & b) & (a & c)`, with `g1`, `g2` read only by the root: three gates for a function
/// of two gates (`a & b & c`).
fn redundant() -> (BitIr, craft_bit::BModuleId, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "i", 0).unwrap();
    let b = ir.add_input(m, "i", 1).unwrap();
    let c = ir.add_input(m, "i", 2).unwrap();
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.and(m, a, c, None).unwrap();
    let root = ir.and(m, g1, g2, None).unwrap();
    ir.add_output(m, "o", 0, root).unwrap();
    (ir, m, root)
}

fn three_leaf_opts() -> WindowOpts {
    WindowOpts {
        count: 100,
        seed: 1,
        min_leaves: 3,
        max_leaves: 3,
        keep: 8,
    }
}

#[test]
fn a_redundant_node_gives_a_gain_of_one() {
    let (ir, m, root) = redundant();
    let r = analyse(&ir, m, &three_leaf_opts(), &ExactOpts::default(), &job()).unwrap();
    let row = r
        .rows
        .iter()
        .find(|r| r.root == root.node())
        .expect("a row for the root");
    assert_eq!(row.window.cone, 3);
    assert_eq!(row.known, Known::Exact(2));
    assert_eq!(row.gain, 1);
    assert!(!row.open);
}

#[test]
fn a_shared_node_is_outside_the_cone_and_leaves_no_gain() {
    let (mut ir, m, root) = redundant();
    // Another output reads g1: the cone of the root is the root and g2.
    let g1 = ir.fanins(root.node())[0];
    ir.add_output(m, "o", 1, g1).unwrap();
    let r = analyse(&ir, m, &three_leaf_opts(), &ExactOpts::default(), &job()).unwrap();
    let row = r.rows.iter().find(|r| r.root == root.node()).unwrap();
    assert_eq!(row.window.cone, 2);
    assert_eq!(row.gain, 0);
    assert_eq!(row.known, Known::Exact(2));
}

#[test]
fn the_cone_stops_at_the_leaves() {
    let (ir, _m, root) = redundant();
    let g = ir.fanins(root.node());
    let mut l = [g[0].node(), g[1].node()];
    l.sort_by_key(|n| n.raw());
    assert_eq!(cone_size(&ir, &|_| 1, root.node(), &l), 1);
}

fn random_module(seed: u64) -> (BitIr, craft_bit::BModuleId) {
    let mut s = seed;
    let mut next = move || {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut pool: Vec<Lit> = (0..10).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    for _ in 0..120 {
        let n = pool.len();
        let ia = (next() % n as u64) as usize;
        let ib = (next() % n as u64) as usize;
        let (ca, cb, x) = (next() % 2 == 0, next() % 2 == 0, next() % 4 == 0);
        let a = if ca { pool[ia].not() } else { pool[ia] };
        let b = if cb { pool[ib].not() } else { pool[ib] };
        let g = if x {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        pool.push(g);
    }
    let n = pool.len();
    for o in 0..6 {
        ir.add_output(m, "o", o, pool[n - 1 - o as usize]).unwrap();
    }
    (ir, m)
}

#[test]
fn the_same_seed_draws_the_same_roots() {
    let (ir, m) = random_module(5);
    let a = sample_roots(&ir, m, 20, 7);
    assert_eq!(a, sample_roots(&ir, m, 20, 7));
    assert_ne!(a, sample_roots(&ir, m, 20, 8));
    assert_eq!(a.len(), 20);
    assert!(a.windows(2).all(|w| w[0].raw() < w[1].raw()));
}

#[test]
fn the_report_does_not_depend_on_the_thread_count() {
    let (ir, m) = random_module(9);
    let o = WindowOpts {
        count: 40,
        seed: 3,
        min_leaves: 3,
        max_leaves: 5,
        keep: 8,
    };
    let ex = ExactOpts {
        conflicts: 2000,
        max_gates: 8,
        ..ExactOpts::default()
    };
    let r = determinism_check(|| analyse(&ir, m, &o, &ex, &job()).unwrap());
    assert_ne!(r.rows.len(), 0);
    for row in &r.rows {
        if let Known::Exact(opt) = row.known {
            assert_eq!(row.gain, row.window.cone.saturating_sub(opt));
        }
    }
}

#[test]
fn the_breaks_give_the_optima_of_the_plain_encoding_on_every_four_input_class() {
    let m = row_mask(4);
    let mut classes: BTreeSet<(u8, u64)> = BTreeSet::new();
    for tt in 0..=m {
        let c = class_of(tt, 4);
        classes.insert((c.k, c.tt));
    }
    let broken = ExactOpts {
        conflicts: 300_000,
        max_gates: 7,
        ..ExactOpts::default()
    };
    let plain = ExactOpts {
        breaks: Breaks::none(),
        ..broken
    };
    let mut compared = 0;
    for &(k, tt) in &classes {
        let (a, b) = (solve(tt, k, &broken), solve(tt, k, &plain));
        // A class that either side leaves open is not compared; an exact answer of one side
        // against an interval of the other must still agree with the interval.
        match (a.gates(), b.gates()) {
            (Some(x), Some(y)) => {
                assert_eq!(x, y, "class {k}/{tt:#06x}");
                compared += 1;
            }
            (Some(x), None) => assert!(x >= b.lower(), "class {k}/{tt:#06x}"),
            (None, Some(y)) => assert!(y >= a.lower(), "class {k}/{tt:#06x}"),
            (None, None) => {}
        }
    }
    assert!(
        compared >= 200,
        "only {compared} classes were decided by both"
    );
}
