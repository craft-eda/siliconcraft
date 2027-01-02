//! The sweeps (`fraig`, `par_fraig`, `functional_reduction`) on the session of a Bit IR module:
//! the result is that of the `IncAig` port (node for node where every call is decided), the function
//! of the module is kept, a merged node's role moves to its representative, a node never merges
//! across regions, a merge needs a proof, the result is the same at any thread count and the work
//! follows the module.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Committed, Lit, NodeKind, Probes};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_kernel::{Job, run_at};
use craft_logic::fraig::{FraigParams, fraig_in};
use craft_logic::inc::IncAig;
use craft_logic::parity::{Compare, Verdict, check, data_dir, run_in_session, via_session_ir};
use craft_logic::{BitNet, Faults, KernelPar, NetError, SweepStats};

use super::apply::Rng;
use super::rewrite_session::{
    committed_ir_is_valid, ensure, kept, live_gates, net, net_in, roles_of,
};

fn session(
    cmds: &'static [&'static str],
) -> impl Fn(&craft_aiger::Aig) -> Result<IncAig, NetError> {
    move |aig| {
        let (x, ir, m) = via_session_ir(aig, cmds, Faults::default())?;
        committed_ir_is_valid(&ir, m).map_err(NetError)?;
        Ok(x)
    }
}

fn run_cmds(ir: &mut BitIr, m: BModuleId, cmds: &[&str], faults: Faults) -> Committed {
    let (mut net, _) = BitNet::open_with(&mut *ir, m, &Serial, faults).unwrap();
    for c in cmds {
        run_in_session(&mut net, c).unwrap();
    }
    net.commit().unwrap().1
}

// ---- I1b: parity on the session ----

#[test]
fn fraig_on_a_session_is_the_network_of_abc_where_every_call_is_decided() {
    let reports = check(
        &data_dir(),
        "fraig",
        Compare::Isomorphic,
        &session(&["fraig"]),
    )
    .unwrap();
    assert!(reports.len() >= 9, "{} rows", reports.len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

#[test]
fn par_fraig_on_a_session_is_the_network_of_abc_where_every_call_is_decided() {
    let reports = check(
        &data_dir(),
        "fraig",
        Compare::Isomorphic,
        &session(&["par_fraig"]),
    )
    .unwrap();
    assert!(reports.len() >= 9, "{} rows", reports.len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

#[test]
fn functional_reduction_on_a_session_is_the_function_of_the_output_of_abc() {
    let reports = check(
        &data_dir(),
        "fraig",
        Compare::Equivalent,
        &session(&["functional_reduction"]),
    )
    .unwrap();
    for r in &reports {
        // `adder_pair` (69 gates against 49 of the sweep of ABC): functional reduction compares a
        // gate only with its transitive fanin and the fanouts of that set, and the two adders of
        // the pair are disjoint cones, so their equal sums are not neighbours and stay apart; the
        // sweep compares every class member with its representative.
        assert!(
            r.ours <= r.reference || r.name == "adder_pair",
            "{}: {} against {}",
            r.name,
            r.ours,
            r.reference
        );
    }
}

// ---- I2 and I8: the function and the order are kept ----

fn random_case(seed: u64) -> Result<(usize, usize, usize), String> {
    let n = net(seed * 6007, 6, 120, 6, seed.is_multiple_of(2));
    let mut ir = n.ir.clone();
    let done = run_cmds(
        &mut ir,
        n.m,
        &["fraig", "par_fraig", "functional_reduction"],
        Faults::default(),
    );
    kept(&n.ir, &ir, n.m)?;
    ensure(done.roles_dropped == 0, "a role is dropped")?;
    ensure(roles_of(&ir, n.m).len() == n.roles, "a role is lost")?;
    for (_, _, l) in roles_of(&ir, n.m) {
        ensure(ir.is_alive(l.node()), "a role names a dead row")?;
    }
    let xors = ir
        .nodes_of(n.m)
        .iter()
        .filter(|x| ir.is_alive(**x) && ir.node_kind(**x) == NodeKind::Xor)
        .count();
    Ok((n.roles, xors, live_gates(&n.ir, n.m) - live_gates(&ir, n.m)))
}

#[test]
fn random_modules_with_xor_rows_regions_and_roles_keep_their_function_and_have_no_loop() {
    let (mut roles, mut xors, mut merged) = (0, 0, 0);
    for seed in 1..=60_u64 {
        let (r, x, m) = random_case(seed).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        roles += r;
        xors += x;
        merged += m;
    }
    assert!(roles > 50 && xors > 50, "{roles} roles, {xors} XOR rows");
    assert!(merged > 20, "{merged} gates merged: the nets are too tame");
}

// ---- the cases: equal cones, a role, two regions, a pair that differs on one row ----

/// `((a & b) & c)` and `(a & (b & c))`, read by two outputs; with `regions`, the first cone is in
/// region 0 and the second in region 1; with `pin`, the role `Sum(0)` of region 0 holds the top of
/// the second cone.
struct Cones {
    ir: BitIr,
    m: BModuleId,
    second: Lit,
}

fn cones(regions: bool, pin: bool) -> Cones {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = |k: u32| regions.then(|| DpRegionId::new(k));
    let g1 = ir.and(m, a, b, r(0)).unwrap();
    let first = ir.and(m, g1, c, r(0)).unwrap();
    let g3 = ir.and(m, b, c, r(1)).unwrap();
    let second = ir.and(m, a, g3, r(1)).unwrap();
    ir.add_output(m, "o", 0, first).unwrap();
    ir.add_output(m, "p", 1, second).unwrap();
    if pin {
        ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), second)]);
    }
    Cones { ir, m, second }
}

fn ands(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .iter()
        .filter(|n| ir.is_alive(**n) && ir.node_kind(**n) == NodeKind::And)
        .count()
}

fn sweep(ir: &mut BitIr, m: BModuleId, p: &FraigParams, f: Faults) -> (SweepStats, Committed) {
    let (mut s, _) = BitNet::open_with(&mut *ir, m, &Serial, f).unwrap();
    let stats = fraig_in(&mut s, p, &Job::default()).unwrap();
    (stats, s.commit().unwrap().1)
}

#[test]
fn equal_cones_of_different_structure_merge_into_one() {
    let c = cones(false, false);
    let mut ir = c.ir.clone();
    let (stats, _) = sweep(&mut ir, c.m, &FraigParams::default(), Faults::default());
    assert_eq!(ands(&ir, c.m), 2, "{stats:?}");
    assert_eq!(stats.proved + stats.structural, 1);
    kept(&c.ir, &ir, c.m).unwrap();
}

/// A node in another region is not merged, whatever its function.
fn across_regions(f: Faults) -> Result<(), String> {
    let c = cones(true, false);
    let mut ir = c.ir.clone();
    let (stats, _) = sweep(&mut ir, c.m, &FraigParams::default(), f);
    ensure(stats.tag_skipped >= 1, "the pair is skipped for its tags")?;
    ensure(ands(&ir, c.m) == 4, "no node merges across regions")?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn a_node_never_merges_with_a_node_of_another_region() {
    across_regions(Faults::default()).unwrap();
}

/// The role of a merged node follows it to the representative.
fn role_follows(f: Faults) -> Result<(), String> {
    let c = cones(false, true);
    let mut ir = c.ir.clone();
    let (_, done) = sweep(&mut ir, c.m, &FraigParams::default(), f);
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let roles = roles_of(&ir, c.m);
    ensure(roles.len() == 1, "the role stays")?;
    ensure(ir.is_alive(roles[0].2.node()), "the role names a live row")?;
    ensure(roles[0].2 != c.second, "the role is on the image")?;
    ensure(ands(&ir, c.m) == 2, "the cones are merged")?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn the_role_of_a_merged_node_follows_it() {
    role_follows(Faults::default()).unwrap();
}

#[test]
fn the_fault_rebuild_roles_not_moved_keeps_the_role_on_the_merged_node() {
    let f = Faults {
        rebuild_roles_not_moved: true,
        ..Faults::default()
    };
    assert_eq!(role_follows(f), Err("the role names a live row".to_owned()));
}

/// The gates the sweep makes take the region of the node they stand for.
fn regions_kept(f: Faults) -> Result<(), String> {
    let c = cones(true, false);
    let mut ir = c.ir.clone();
    sweep(&mut ir, c.m, &FraigParams::default(), f);
    let regions: Vec<Option<DpRegionId>> = ir
        .nodes_of(c.m)
        .into_iter()
        .filter(|n| ir.is_alive(*n) && ir.node_kind(*n) == NodeKind::And)
        .map(|n| ir.node_dp_region(n))
        .collect();
    ensure(
        regions
            .iter()
            .filter(|r| **r == Some(DpRegionId::new(0)))
            .count()
            == 2
            && regions
                .iter()
                .filter(|r| **r == Some(DpRegionId::new(1)))
                .count()
                == 2,
        "every gate of the sweep is in the region of its node",
    )
}

#[test]
fn the_gates_of_a_sweep_take_the_region_of_their_node() {
    regions_kept(Faults::default()).unwrap();
}

#[test]
fn the_fault_rebuild_tag_lost_makes_the_gates_of_a_sweep_in_no_region() {
    let f = Faults {
        rebuild_tag_lost: true,
        ..Faults::default()
    };
    assert_eq!(
        regions_kept(f),
        Err("every gate of the sweep is in the region of its node".to_owned())
    );
}

/// `x0` and `x0 & !(x1 & ... & x15)`: they differ on one row in 65536, so the simulation does not
/// tell them apart and only the proof does. Without it they are merged and the function changes.
fn one_row(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let x: Vec<Lit> = (0..16).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut all = x[1];
    for &l in &x[2..] {
        all = ir.and(m, all, l, None).unwrap();
    }
    let g = ir.and(m, x[0], Lit::from_raw(all.raw() ^ 1), None).unwrap();
    ir.add_output(m, "o", 0, x[0]).unwrap();
    ir.add_output(m, "p", 1, g).unwrap();
    let before = ir.clone();
    let p = FraigParams {
        gen_iters: 0,
        rounds: 2,
        ..FraigParams::default()
    };
    let (stats, _) = sweep(&mut ir, m, &p, f);
    ensure(
        stats.proved == 0 || f.sweep_unproved,
        "a pair that differs is never proved",
    )?;
    kept(&before, &ir, m)
}

#[test]
fn a_pair_that_differs_on_one_row_is_told_apart_by_the_solver() {
    one_row(Faults::default()).unwrap();
}

#[test]
fn the_fault_sweep_unproved_merges_on_the_simulation_alone() {
    let f = Faults {
        sweep_unproved: true,
        ..Faults::default()
    };
    assert_eq!(one_row(f), Err("miter: the function changed".to_owned()));
}

// ---- I7: the same result at 1, 8 and 16 threads ----

#[test]
fn the_result_is_the_same_at_1_8_and_16_threads() {
    let n = net(77 * 6007, 12, 1500, 40, true);
    let cmds = ["fraig", "par_fraig", "functional_reduction"];
    let run = |threads: usize| {
        let mut ir = n.ir.clone();
        ir.unshare();
        let m = n.m;
        if threads == 1 {
            let (mut s, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
            for c in cmds {
                run_in_session(&mut s, c).unwrap();
            }
            s.commit_with(&Serial).unwrap();
        } else {
            run_at(threads, || {
                let (mut s, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
                for c in cmds {
                    run_in_session(&mut s, c).unwrap();
                }
                s.commit_with(&KernelPar).unwrap();
            })
            .unwrap();
        }
        ir
    };
    let want = run(1);
    let digest = |ir: &BitIr| {
        ir.module_digests(
            &KernelPar,
            &craft_db::DpRegionTable::default().extended_to(4),
        )
    };
    let d1 = digest(&want);
    for t in [8, 16] {
        let got = run(t);
        assert!(got.content_eq(&want), "{t} threads: the IR");
        assert_eq!(digest(&got).body, d1.body, "{t} threads: the digest");
    }
    assert!(!want.content_eq(&n.ir), "the run changed nothing");
    kept(&n.ir, &want, n.m).unwrap();
}

// ---- I10 and I11: the cost follows the module ----

/// The rows the probes counted and the bytes of the session for a sweep of module `m`, in an IR
/// that holds a module `b` of `others` gates before it.
fn work(others: usize) -> (u64, u64) {
    let mut ir = BitIr::new();
    let mb = ir.add_module("b");
    let ins: Vec<Lit> = (0..6).map(|i| ir.add_input(mb, "i", i).unwrap()).collect();
    let mut rng = Rng(11);
    let mut sig = ins.clone();
    for _ in 0..others {
        let lo = sig.len().saturating_sub(16);
        let x = sig[lo + rng.below(sig.len() - lo)];
        let y = sig[lo + rng.below(sig.len() - lo)];
        sig.push(ir.and(mb, x, y, None).unwrap());
    }
    ir.add_output(mb, "o", 0, *sig.last().unwrap()).unwrap();
    let n = net_in(ir, 5 * 6007, 6, 150, 5, false);
    let mut ir = n.ir.clone();
    ir.set_probes(Probes::counting());
    let (mut s, _) = BitNet::open(&mut ir, n.m, &Serial).unwrap();
    for c in ["fraig", "par_fraig", "functional_reduction"] {
        run_in_session(&mut s, c).unwrap();
    }
    let bytes: u64 = s.footprint().iter().map(|(_, b)| b.used).sum();
    s.commit().unwrap();
    (ir.probes().rows.get(), bytes)
}

#[test]
fn a_sweep_of_one_module_visits_no_row_of_another_and_its_memory_follows_its_own_nodes() {
    let small = work(20);
    let big = work(4000);
    assert_eq!(small, big);
    let (rows, bytes) = small;
    assert!(rows > 0 && bytes > 0, "{rows} {bytes}");
}
