//! SAT sweeping (the port of ABC `&fraig -x`) and functional reduction (the port of mockturtle
//! `functional_reduction`): merges of equal, opposite and constant nodes, the pairs that are told
//! apart or left open, the tags, the job, and the recorded rows of ABC.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test helpers: the sizes are small and a failure is the test failing"
)]

use std::path::PathBuf;

use sc_kernel::Job;
use sc_logic::net::{NetError, from_aig};
use sc_logic::parity::{
    Compare, Recipe, Verdict, check, data_dir, equivalent, regenerate, rows, run, sweep_inputs,
};
use sc_logic::{
    FrParams, FraigParams, LocalLit, SweepError, Xag, fraig, functional_reduction, isomorphic,
};

fn same_function(a: &Xag, b: &Xag) -> bool {
    let (eq, exhaustive) = equivalent(a, b).unwrap();
    assert!(exhaustive, "the test networks have at most 16 inputs");
    eq
}

/// `(a & b) & c` and `a & (b & c)`: equal functions, two structures.
fn cones() -> Xag {
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let o1 = x.and(ab, c);
    let bc = x.and(b, c);
    let o2 = x.and(a, bc);
    x.add_output(o1);
    x.add_output(o2);
    x
}

/// `a ^ b` and `a == b`, each as a sum of products: opposite functions.
fn opposite_cones() -> Xag {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let (p, q) = (x.and(a, b.not()), x.and(a.not(), b));
    let o1 = x.or(p, q);
    let (r, s) = (x.and(a, b), x.and(a.not(), b.not()));
    let eq = x.or(r, s);
    x.add_output(o1);
    x.add_output(eq);
    x
}

/// `(a & b) & (a & !b)`: the constant 0, not seen by the hashing.
fn hidden_zero() -> Xag {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let (p, q) = (x.and(a, b), x.and(a, b.not()));
    let z = x.and(p, q);
    x.add_output(z);
    x
}

/// The AND of 16 inputs and the AND of the first 15: the same on all but one of the 65536 rows,
/// so no random simulation of a few thousand patterns tells them apart.
fn nearly_equal() -> Xag {
    let mut x = Xag::new(16);
    let mut f = x.input(0);
    let mut g = LocalLit::TRUE;
    for i in 1..16 {
        f = x.and(f, x.input(i));
        if i == 14 {
            g = f;
        }
    }
    x.add_output(f);
    x.add_output(g);
    x
}

/// Random networks of AND and XOR gates over 8 inputs, with the operands read in a random order.
fn random_net(seed: u64, gates: usize) -> Xag {
    random_net_with(seed, gates, true)
}

/// [`random_net`], with or without XOR gates.
fn random_net_with(seed: u64, gates: usize, xors: bool) -> Xag {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut x = Xag::new(8);
    let mut pool: Vec<LocalLit> = (0..8).map(|i| x.input(i)).collect();
    for _ in 0..gates {
        let pick = |n: &mut dyn FnMut() -> u64, pool: &[LocalLit]| {
            let l = pool[(n() % pool.len() as u64) as usize];
            l.not_if(n().is_multiple_of(2))
        };
        let (a, b) = (pick(&mut next, &pool), pick(&mut next, &pool));
        let g = if xors && next() % 4 == 0 {
            x.xor(a, b)
        } else {
            x.and(a, b)
        };
        pool.push(g);
    }
    for k in 0..6 {
        x.add_output(pool[pool.len() - 1 - k * 3]);
    }
    x.cleanup_dangling()
}

fn sweep(x: &Xag, p: &FraigParams) -> sc_logic::Sweep<sc_logic::SweepStats> {
    fraig(x, p, &Job::default()).unwrap()
}

/// `x0` and `x0 & !(x1 & ... & x15)`: the second is below the first, and differs from it on one
/// row in 65536 only where `x0` is 1, so only the second solver call of the pair (`x0 = 1`,
/// other 0) finds it.
fn one_direction() -> Xag {
    let mut x = Xag::new(16);
    let mut all = x.input(1);
    for i in 2..16 {
        all = x.and(all, x.input(i));
    }
    let f = x.and(x.input(0), all.not());
    x.add_output(x.input(0));
    x.add_output(f);
    x
}

#[test]
fn a_pair_that_differs_in_one_direction_only_is_told_apart_by_the_second_call() {
    let x = one_direction();
    let p = FraigParams {
        gen_iters: 0,
        rounds: 2,
        ..FraigParams::default()
    };
    let s = sweep(&x, &p);
    assert!(s.stats.disproved >= 1, "{:?}", s.stats);
    assert_eq!(s.stats.proved, 0, "{:?}", s.stats);
    assert!(same_function(&x, &s.xag));
    assert_eq!(s.xag.num_gates(), x.num_gates());
}

#[test]
fn equal_cones_of_different_structure_merge_into_one() {
    let x = cones();
    assert_eq!(x.num_gates(), 4);
    let s = sweep(&x, &FraigParams::default());
    assert_eq!(s.xag.num_gates(), 2, "one product of three inputs is kept");
    assert!(same_function(&x, &s.xag));
    assert_eq!(s.stats.proved + s.stats.structural, 1);
    assert_eq!(s.stats.open, 0);
}

#[test]
fn a_complement_merges_as_a_complemented_edge() {
    let x = opposite_cones();
    let s = sweep(&x, &FraigParams::default());
    assert!(same_function(&x, &s.xag));
    assert_eq!(s.xag.num_gates(), 3, "a ^ b once: two products and the sum");
    assert_eq!(s.xag.outputs()[0].node(), s.xag.outputs()[1].node());
    assert_ne!(s.xag.outputs()[0].is_compl(), s.xag.outputs()[1].is_compl());
}

#[test]
fn a_node_equal_to_the_constant_is_replaced_by_it() {
    let x = hidden_zero();
    let s = sweep(&x, &FraigParams::default());
    assert_eq!(s.xag.num_gates(), 0);
    assert_eq!(s.xag.outputs(), &[LocalLit::FALSE]);
    assert!(s.stats.proved >= 1);
}

#[test]
fn a_pair_equal_on_every_pattern_but_different_is_told_apart_by_the_solver() {
    let x = nearly_equal();
    // Without the guided simulation only the solver can tell the two outputs apart.
    let p = FraigParams {
        gen_iters: 0,
        rounds: 2,
        ..FraigParams::default()
    };
    let s = sweep(&x, &p);
    assert!(s.stats.disproved >= 1, "{:?}", s.stats);
    assert_eq!(s.stats.proved, 0, "{:?}", s.stats);
    assert!(s.stats.patterns >= 1);
    assert!(same_function(&x, &s.xag), "a wrong merge changes an output");
    assert_eq!(s.xag.num_gates(), x.num_gates());
}

#[test]
fn the_guided_simulation_tells_the_pair_apart_before_the_solver_is_asked() {
    let x = nearly_equal();
    let s = sweep(&x, &FraigParams::default());
    assert!(s.stats.guided >= 1, "{:?}", s.stats);
    assert!(same_function(&x, &s.xag));
    let blind = sweep(
        &x,
        &FraigParams {
            gen_iters: 0,
            rounds: 2,
            ..FraigParams::default()
        },
    );
    assert!(s.stats.sat_calls < blind.stats.sat_calls, "{:?}", s.stats);
}

#[test]
fn a_pair_the_budget_leaves_open_is_counted_and_not_merged() {
    let x = cones();
    let p = FraigParams {
        conflicts: Some(0),
        ..FraigParams::default()
    };
    let s = sweep(&x, &p);
    assert_eq!(s.stats.open, 1, "{:?}", s.stats);
    assert_eq!(s.stats.proved, 0);
    assert_eq!(s.xag.num_gates(), 4, "an open pair is not merged");
    assert!(same_function(&x, &s.xag));
}

#[test]
fn nodes_with_another_tag_are_not_merged() {
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and_tagged(a, b, 1);
    let o1 = x.and_tagged(ab, c, 1);
    let bc = x.and_tagged(b, c, 2);
    let o2 = x.and_tagged(a, bc, 2);
    x.add_output(o1);
    x.add_output(o2);
    let s = sweep(&x, &FraigParams::default());
    assert_eq!(s.xag.num_gates(), 4);
    assert_eq!(s.stats.tag_skipped, 1);
    assert_eq!(s.stats.proved, 0);
}

#[test]
fn the_job_limits_the_solver_and_its_error_is_passed_up() {
    let job = Job::new(Some(0));
    let err = fraig(&cones(), &FraigParams::default(), &job).unwrap_err();
    match err {
        SweepError::Job(d) => assert_eq!(d.code().as_str(), "KRN0002"),
        other => panic!("{other}"),
    }
    let job = Job::default();
    job.cancel();
    match fraig(&cones(), &FraigParams::default(), &job).unwrap_err() {
        SweepError::Job(d) => assert_eq!(d.code().as_str(), "KRN0003"),
        other => panic!("{other}"),
    }
}

#[test]
fn the_same_seed_gives_the_same_network_and_counts() {
    let x = random_net(7, 120);
    let a = sweep(&x, &FraigParams::default());
    let b = sweep(&x, &FraigParams::default());
    assert!(isomorphic(&a.xag, &b.xag));
    assert_eq!(a.stats, b.stats);
}

#[test]
fn random_networks_keep_their_function_and_never_grow() {
    for seed in 1..=24 {
        let x = random_net(seed, 150);
        let s = sweep(&x, &FraigParams::default());
        assert!(same_function(&x, &s.xag), "seed {seed}");
        assert!(s.xag.num_gates() <= x.num_gates(), "seed {seed}");
        let y = random_net_with(seed, 150, false);
        let f = functional_reduction(&y, &FrParams::default(), &Job::default()).unwrap();
        assert!(same_function(&y, &f.xag), "seed {seed}");
        assert!(f.xag.num_gates() <= y.num_gates(), "seed {seed}");
    }
}

#[test]
fn small_words_and_few_rounds_still_give_a_sound_result() {
    for seed in 1..=8 {
        let x = random_net(seed, 100);
        let p = FraigParams {
            words: 1,
            rounds: 1,
            gen_iters: 3,
            ..FraigParams::default()
        };
        let s = sweep(&x, &p);
        assert!(same_function(&x, &s.xag), "seed {seed}");
    }
}

#[test]
fn functional_reduction_merges_equal_opposite_and_constant_nodes() {
    let job = Job::default();
    let f = functional_reduction(&cones(), &FrParams::default(), &job).unwrap();
    assert_eq!(f.xag.num_gates(), 2);
    assert_eq!(f.stats.equ_accepts, 1);
    assert_eq!(f.stats.reductions, 1);

    let x = opposite_cones();
    let f = functional_reduction(&x, &FrParams::default(), &job).unwrap();
    assert!(same_function(&x, &f.xag));
    assert_eq!(f.xag.num_gates(), 3);

    let f = functional_reduction(&hidden_zero(), &FrParams::default(), &job).unwrap();
    assert_eq!(f.xag.num_gates(), 0);
    assert_eq!(f.stats.const_accepts, 1);
}

#[test]
fn functional_reduction_tells_a_nearly_equal_pair_apart_and_counts_timeouts() {
    let job = Job::default();
    let x = nearly_equal();
    let f = functional_reduction(&x, &FrParams::default(), &job).unwrap();
    assert!(f.stats.cex >= 1, "{:?}", f.stats);
    assert_eq!(f.stats.reductions, 0, "{:?}", f.stats);
    assert!(same_function(&x, &f.xag));
    assert_eq!(f.xag.num_gates(), x.num_gates());

    let p = FrParams {
        conflicts: Some(0),
        ..FrParams::default()
    };
    let f = functional_reduction(&cones(), &p, &job).unwrap();
    assert!(f.stats.timeouts >= 1, "{:?}", f.stats);
    assert_eq!(f.stats.reductions, 0);
    assert_eq!(f.xag.num_gates(), 4, "a pair over the limit is not merged");
}

// The recorded rows of ABC (`&fraig -x`).

fn ours(aig: &sc_aiger::Aig) -> Result<Xag, NetError> {
    let x = from_aig(aig)?;
    fraig(&x, &FraigParams::default(), &Job::default())
        .map(|s| s.xag)
        .map_err(|e| NetError(e.to_string()))
}

#[test]
fn the_rows_name_their_source() {
    let rs = rows(&data_dir(), "fraig").unwrap();
    assert_eq!(rs.len(), sweep_inputs().len());
    for r in rs {
        assert!(
            r.command.contains("&fraig -x") && r.command.contains("{in}"),
            "{}",
            r.name
        );
        assert_eq!(r.tool, "abc");
        assert_eq!(r.commit.len(), 40, "{}", r.name);
    }
}

#[test]
fn fraig_is_the_function_of_the_recorded_output_of_abc() {
    let reports = check(&data_dir(), "fraig", Compare::Equivalent, &ours).unwrap();
    assert_eq!(reports.len(), sweep_inputs().len());
}

#[test]
fn fraig_has_the_node_count_of_abc_and_the_same_network_where_all_calls_are_decided() {
    let reports = run(&data_dir(), "fraig", Compare::Isomorphic, &ours).unwrap();
    for r in &reports {
        assert_eq!(r.ours, r.reference, "{}: node count against ABC", r.name);
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
    }
}

/// Rewrites `tests/data/fraig` with the ABC of the nix pin. Run by hand:
/// `nix develop .#ref -c cargo nextest run -p sc-logic --run-ignored only`.
#[test]
#[ignore = "runs ABC: needs SC_ABC (nix develop .#ref)"]
fn regenerate_fraig_rows_with_abc() {
    let abc = PathBuf::from(std::env::var("SC_ABC").expect("SC_ABC is set by `nix develop .#ref`"))
        .join("bin")
        .join("abc");
    let recipe = Recipe {
        tool: &abc,
        tool_name: "abc",
        script: "read_aiger {in}; strash; &get; &fraig -x; &put; write_aiger {out}",
        commit: "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69",
        date: "2026-11-28",
    };
    regenerate(&data_dir(), "fraig", &recipe, &sweep_inputs()).unwrap();
}

fn ours_fr(aig: &sc_aiger::Aig) -> Result<Xag, NetError> {
    let x = from_aig(aig)?;
    functional_reduction(&x, &FrParams::default(), &Job::default())
        .map(|s| s.xag)
        .map_err(|e| NetError(e.to_string()))
}

#[test]
fn functional_reduction_is_the_function_of_the_recorded_output_of_abc() {
    let reports = check(&data_dir(), "fraig", Compare::Equivalent, &ours_fr).unwrap();
    for r in &reports {
        assert!(
            r.ours <= r.reference || r.name == "adder_pair",
            "{}: {} against {}",
            r.name,
            r.ours,
            r.reference
        );
    }
}

#[test]
fn functional_reduction_refuses_xor_gates_and_tags() {
    let mut x = Xag::new(2);
    let g = x.xor(x.input(0), x.input(1));
    x.add_output(g);
    let job = Job::default();
    assert!(matches!(
        functional_reduction(&x, &FrParams::default(), &job),
        Err(SweepError::Unsupported(_))
    ));
    let mut y = Xag::new(2);
    let g = y.and_tagged(y.input(0), y.input(1), 3);
    y.add_output(g);
    assert!(matches!(
        functional_reduction(&y, &FrParams::default(), &job),
        Err(SweepError::Unsupported(_))
    ));
}

/// Why `functional_reduction` can be smaller than the sweep on a row: it may replace a node by a
/// later node that is equal to it (the fanouts of the nodes of its fanin, `skip_fanout`), while
/// the sweep always keeps the lowest node of a class. Without the fanout candidates it keeps
/// the first structure and does worse than the sweep on `parity8`.
#[test]
fn functional_reduction_beats_the_sweep_through_the_fanout_candidates() {
    let row = rows(&data_dir(), "fraig")
        .unwrap()
        .into_iter()
        .find(|r| r.name == "parity8")
        .unwrap();
    let x = from_aig(&sc_logic::parity::read_aig(&row.input).unwrap()).unwrap();
    let job = Job::default();
    let with = functional_reduction(&x, &FrParams::default(), &job).unwrap();
    let without = functional_reduction(
        &x,
        &FrParams {
            skip_fanout: 0,
            ..FrParams::default()
        },
        &job,
    )
    .unwrap();
    let sweep = fraig(&x, &FraigParams::default(), &job).unwrap();
    assert_eq!(with.xag.num_gates(), 21);
    assert_eq!(sweep.xag.num_gates(), 30);
    assert_eq!(without.xag.num_gates(), 39);
    for y in [&with.xag, &without.xag, &sweep.xag] {
        assert!(same_function(&x.cleanup_dangling(), y));
    }
}
