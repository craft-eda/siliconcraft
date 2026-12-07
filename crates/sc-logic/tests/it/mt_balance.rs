//! `mt_balance`: the port of mockturtle `balancing` (SOP rebalancing) on the session of a Bit IR
//! module: node for node the recorded rows of the `sop-balance` pass of the mockturtle driver,
//! the function and the regions and roles kept, the same result at 1, 8 and 16 threads.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use sc_bit::aiger::{aig_to_module, module_to_aig};
use sc_bit::flat::Serial;
use sc_bit::{BModuleId, BitIr, NodeKind};
use sc_core::id::DpRegionId;
use sc_db::Role;
use sc_kernel::run_at;
use sc_logic::frozen::{ACTIVE_EDIT, EDIT};
use sc_logic::inc::IncAig;
use sc_logic::mt_balance::{MtBalanceParams, mt_balance_in};
use sc_logic::net::from_aig;
use sc_logic::parity::{Compare, Verdict, check, data_dir, run_in_session};
use sc_logic::{BitNet, Faults, KernelPar, NetError, Network, Storage};

use super::balance_session::{ands, chain, in_cone};
use super::rewrite_session::{depth_of, ensure, kept, net, roles_of};

/// The port on the module of `aig` as it is written: the nodes are in the order of the file, as
/// mockturtle reads them (`from_aig` would number them in the order of ABC).
fn session_with(aig: &sc_aiger::Aig, faults: Faults) -> Result<IncAig, NetError> {
    let err = |what: &str, d: &dyn std::fmt::Debug| NetError(format!("{what}: {d:?}"));
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(aig, &mut ir, "m").map_err(|d| err("module", &d))?;
    {
        let (mut net, _) =
            BitNet::open_with(&mut ir, m, &Serial, faults).map_err(|d| err("open", &d))?;
        mt_balance_in(&mut net, MtBalanceParams::default()).map_err(|d| err("balance", &d))?;
        net.commit().map_err(|d| err("commit", &d))?;
    }
    let out = module_to_aig(&ir, m).map_err(|d| err("read back", &d))?;
    from_aig(&out)
}

fn grade(faults: Faults) -> Result<Vec<sc_logic::parity::RowReport>, String> {
    check(&data_dir(), "mt_sop_balance", Compare::Isomorphic, &|a| {
        session_with(a, faults)
    })
}

/// The port is the network of mockturtle node for node on every recorded row.
#[test]
fn balancing_is_node_for_node_the_output_of_mockturtle() {
    let reports = grade(Faults::default()).unwrap();
    assert_eq!(reports.len(), 11);
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

/// Keeping the later candidate is not the network of mockturtle.
#[test]
fn the_fault_that_keeps_the_worse_candidate_is_not_the_output_of_mockturtle() {
    let f = Faults {
        mt_balance_keeps_worse: true,
        ..Faults::default()
    };
    let e = grade(f).unwrap_err();
    assert!(e.contains("not the same network"), "{e}");
}

/// Results of a level stored under the wrong nodes are not the network of mockturtle.
#[test]
fn the_fault_that_stores_the_results_of_a_level_out_of_order_is_not_the_output_of_mockturtle() {
    let f = Faults {
        mt_balance_results_unordered: true,
        ..Faults::default()
    };
    // the plans of the nodes of a level are stored under the wrong nodes
    let e = grade(f).unwrap_err();
    assert!(e.contains("not the same network"), "{e}");
}

/// The levels of the network against the one the rows record: balancing with 6-leaf cuts of the
/// input network is no deeper than it.
#[test]
fn the_port_does_not_make_the_network_deeper() {
    for (name, aig) in sc_logic::fixtures::balance_inputs() {
        let before = sc_logic::depth(&from_aig(&aig).unwrap());
        let after = sc_logic::depth(&session_with(&aig, Faults::default()).unwrap());
        assert!(after <= before, "{name}: {after} against {before}");
    }
}

// ---- the function, the regions and the roles ----

fn mt(ir: &mut BitIr, m: BModuleId, faults: Faults) -> sc_bit::Committed {
    let (mut net, _) = BitNet::open_with(&mut *ir, m, &Serial, faults).unwrap();
    run_in_session(&mut net, "mt_balance").unwrap();
    net.commit().unwrap().1
}

#[test]
fn random_modules_with_xor_rows_regions_and_roles_keep_their_function() {
    let (mut with_roles, mut xors) = (0, 0);
    for seed in 1..=120_u64 {
        let n = net(seed * 6007, 6, 120, 6, seed.is_multiple_of(2));
        let mut ir = n.ir.clone();
        let done = mt(&mut ir, n.m, Faults::default());
        kept(&n.ir, &ir, n.m).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert_eq!(done.roles_dropped, 0, "seed {seed}");
        assert_eq!(roles_of(&ir, n.m).len(), n.roles, "seed {seed}");
        with_roles += n.roles;
        xors += ir
            .nodes_of(n.m)
            .iter()
            .filter(|x| ir.is_alive(**x) && ir.node_kind(**x) == NodeKind::Xor)
            .count();
    }
    assert!(with_roles > 100 && xors > 100, "{with_roles} {xors}");
}

/// A pinned node is a boundary of the cuts: the role names a node that the output reads.
fn pinned_boundary(f: Faults) -> Result<(), String> {
    let c = chain(Some(0), true, true);
    let mut ir = c.ir.clone();
    let done = mt(&mut ir, c.m, f);
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let roles = roles_of(&ir, c.m);
    ensure(roles.len() == 1, "the role stays")?;
    let held = roles[0].2;
    ensure(ir.is_alive(held.node()), "the role names a live row")?;
    let out = sc_bit::Lit::from_raw(ir.port_info(ir.ports_of(c.m)[5]).driver);
    ensure(
        in_cone(&ir, out, held),
        "the node of the role is in the cone of the output",
    )?;
    ensure(
        depth_of(&ir, c.m)? < depth_of(&c.ir, c.m)?,
        "the chain is balanced",
    )?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn a_pinned_node_is_a_boundary_of_the_cuts() {
    pinned_boundary(Faults::default()).unwrap();
}

#[test]
fn the_fault_balance_pins_not_boundary_leaves_the_role_out_of_the_cone() {
    let f = Faults {
        balance_pins_not_boundary: true,
        ..Faults::default()
    };
    assert_eq!(
        pinned_boundary(f),
        Err("the node of the role is in the cone of the output".to_owned())
    );
}

/// The gates of the result take the region of the root they stand for.
fn region_kept(f: Faults) -> Result<(), String> {
    let c = chain(Some(0), false, true);
    let mut ir = c.ir.clone();
    mt(&mut ir, c.m, f);
    let rows = ands(&ir, c.m);
    ensure(rows.len() == 4, "four gates")?;
    ensure(
        rows.iter()
            .all(|n| ir.node_dp_region(*n) == Some(DpRegionId::new(0))),
        "every gate is in the region of its root",
    )?;
    ensure(
        depth_of(&ir, c.m)? < depth_of(&c.ir, c.m)?,
        "the chain is balanced",
    )?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn the_gates_of_the_result_take_the_region_of_their_root() {
    region_kept(Faults::default()).unwrap();
}

#[test]
fn the_fault_rebuild_tag_lost_makes_the_gates_in_no_region() {
    let f = Faults {
        rebuild_tag_lost: true,
        ..Faults::default()
    };
    assert_eq!(
        region_kept(f),
        Err("every gate is in the region of its root".to_owned())
    );
}

/// An unread pinned node gets an image: the role names a live row.
#[test]
fn an_unread_pinned_node_gets_an_image_and_its_role_moves() {
    {
        let c = chain(Some(0), true, false);
        let mut ir = c.ir.clone();
        let done = mt(&mut ir, c.m, Faults::default());
        assert_eq!(done.roles_dropped, 0);
        let roles = roles_of(&ir, c.m);
        assert_eq!(roles.len(), 1);
        assert!(ir.is_alive(roles[0].2.node()));
        kept(&c.ir, &ir, c.m).unwrap();
    }
    let f = Faults {
        rebuild_pins_not_roots: true,
        ..Faults::default()
    };
    let c = chain(Some(0), true, false);
    let mut ir = c.ir.clone();
    let done = mt(&mut ir, c.m, f);
    let alive = roles_of(&ir, c.m)
        .first()
        .is_some_and(|r| ir.is_alive(r.2.node()));
    assert!(
        done.roles_dropped > 0 || !alive,
        "the fault makes no difference"
    );
}

/// An XOR row is a leaf with its own arrival: the chain over it is balanced to it, the row is
/// copied once.
#[test]
fn an_xor_row_is_a_leaf_with_its_arrival_and_is_copied() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<_> = (0..8).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut c = ins[0];
    for &x in &ins[1..6] {
        c = ir.and(m, c, x, None).unwrap();
    }
    let x = ir.xor(m, c, ins[6], None).unwrap();
    let mut top = x;
    for &y in &ins[..4] {
        top = ir.and(m, top, y, None).unwrap();
    }
    ir.add_output(m, "o", 0, top).unwrap();
    let before = ir.clone();
    mt(&mut ir, m, Faults::default());
    kept(&before, &ir, m).unwrap();
    let xors = ir
        .nodes_of(m)
        .iter()
        .filter(|n| ir.is_alive(**n) && ir.node_kind(**n) == NodeKind::Xor)
        .count();
    assert_eq!(xors, 1);
    assert!(depth_of(&ir, m).unwrap() < depth_of(&before, m).unwrap());
}

// ---- the same result at 1, 8 and 16 threads ----

#[test]
fn the_result_is_the_same_at_1_8_and_16_threads() {
    let n = net(77 * 6007, 12, 3000, 40, true);
    let run = |threads: usize| {
        let mut ir = n.ir.clone();
        ir.unshare();
        let m = n.m;
        run_at(threads, || {
            let (mut s, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
            mt_balance_in(&mut s, MtBalanceParams::default()).unwrap();
            s.commit_with(&KernelPar).unwrap();
        })
        .unwrap();
        ir
    };
    let want = run(1);
    let digest =
        |ir: &BitIr| ir.module_digests(&KernelPar, &sc_db::DpRegionTable::default().extended_to(4));
    let d1 = digest(&want);
    for t in [8, 16] {
        let got = run(t);
        assert!(got.content_eq(&want), "{t} threads: the IR");
        assert_eq!(digest(&got).body, d1.body, "{t} threads: the digest");
    }
    assert!(!want.content_eq(&n.ir), "the run changed nothing");
    kept(&n.ir, &want, n.m).unwrap();
}

// ---- the rule of roles: a pinned node takes no leaf of another region ----

/// `P = F & !(!F & !x)` in region 0, with `F = a & b` in region 1, and the role `Sum(0)` on `P`.
/// The cut `{F, x}` of `P` has the function of the leaf `F`, so the best candidate is the bare
/// leaf; the role would move into region 1. Returns the region of the node the role names after
/// the command, and the module.
fn pinned_across_regions(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, x] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let (home, other) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let big_f = ir.and(m, a, b, other).unwrap();
    let inner = ir.and(m, big_f.not(), x.not(), home).unwrap();
    let p = ir.and(m, big_f, inner.not(), home).unwrap();
    ir.add_output(m, "o", 0, p).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), p)]);
    let before = ir.clone();
    let done = mt(&mut ir, m, f);
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let roles = roles_of(&ir, m);
    ensure(roles.len() == 1, "the role stays")?;
    ensure(
        ir.node_dp_region(roles[0].2.node()) == home,
        "the role is on a node of its own region",
    )?;
    kept(&before, &ir, m)
}

#[test]
fn a_pinned_node_takes_no_leaf_of_another_region() {
    pinned_across_regions(Faults::default()).unwrap();
}

#[test]
fn the_fault_pinned_root_across_tags_moves_the_role_into_the_other_region() {
    let f = Faults {
        pinned_root_across_tags: true,
        ..Faults::default()
    };
    assert_eq!(
        pinned_across_regions(f),
        Err("the role is on a node of its own region".to_owned())
    );
}

// ---- a frozen gate is copied over the images of its operands ----

/// `(((a & b) & c) & d) & e` with the third gate `(a & b & c) & d` frozen: it stays a gate over the
/// images of its own operands, and it is a leaf of the cuts above it, so the output still reads it
/// (cut through, the output would read the five inputs balanced, one level less, and the frozen
/// gate would be gone).
fn frozen_copy(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<_> = (0..5).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let g1 = ir.and(m, ins[0], ins[1], None).unwrap();
    let g2 = ir.and(m, g1, ins[2], None).unwrap();
    let g3 = ir.and(m, g2, ins[3], None).unwrap();
    let g4 = ir.and(m, g3, ins[4], None).unwrap();
    ir.add_output(m, "o", 0, g4).unwrap();
    let before = ir.clone();
    {
        let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
        net.set_frozen_active(ACTIVE_EDIT);
        net.freeze(g3.node().raw(), EDIT);
        mt_balance_in(&mut net, MtBalanceParams::default()).unwrap();
        let live: Vec<u32> = (1..net.num_ids())
            .filter(|&n| net.gate_of(n).is_some() && net.frozen(n))
            .collect();
        ensure(live.len() == 1, "the frozen gate is made again")?;
        let g = net.gate_of(live[0]).unwrap();
        let below: Vec<_> = g
            .fanins
            .iter()
            .filter_map(|l| net.gate_of(l.node()))
            .collect();
        ensure(
            below.len() == 1,
            "it reads the gate of its first operands and an input",
        )?;
        net.commit().unwrap();
    }
    kept(&before, &ir, m)
}

#[test]
fn a_frozen_gate_is_copied_over_the_images_of_its_operands() {
    frozen_copy(Faults::default()).unwrap();
}

#[test]
fn the_fault_frozen_cut_through_loses_the_frozen_gate() {
    let f = Faults {
        frozen_cut_through: true,
        ..Faults::default()
    };
    assert_eq!(
        frozen_copy(f),
        Err("the frozen gate is made again".to_owned())
    );
}

// ---- the levels of the session are not read ----

/// The levels of the XOR rows are stale (a fault of the session): the pass groups the gates by the
/// levels that it computes from the operands, so the function is kept.
#[test]
fn stale_levels_of_the_session_do_not_change_the_result() {
    let f = Faults {
        xor_levels_stale: true,
        ..Faults::default()
    };
    for seed in 1..=60_u64 {
        let n = net(seed * 6007, 6, 120, 6, false);
        let (mut a, mut b) = (n.ir.clone(), n.ir.clone());
        mt(&mut a, n.m, Faults::default());
        mt(&mut b, n.m, f);
        kept(&n.ir, &b, n.m).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert!(
            a.content_eq(&b),
            "seed {seed}: the result follows the levels of the session"
        );
    }
}
