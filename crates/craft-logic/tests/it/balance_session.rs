//! `balance` on the session of a Bit IR module: the result is that of the `IncAig` port node for
//! node (`Abc_NtkBalance`), the function of the module is kept, the rebuild keeps the roles, pins
//! and region tags of what it rebuilds, the result is the same at any thread count, and the work
//! follows the module.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use std::collections::BTreeSet;

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Committed, Lit, NodeKind, Probes};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_kernel::run_at;
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::via_inc;
use craft_logic::parity::{Compare, Verdict, check, data_dir, run_in_session, via_session_ir};
use craft_logic::script_cases::groups;
use craft_logic::{BitNet, Faults, KernelPar, NetError, isomorphic};

use super::apply::Rng;
use super::rewrite_session::{
    committed_ir_is_valid, dead_and_net, depth_of, ensure, kept, live_gates, net, net_in, roles_of,
    unread_unpinned,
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

/// The commands in one session on `ir`, then the commit.
pub(super) fn run_cmds(ir: &mut BitIr, m: BModuleId, cmds: &[&str], faults: Faults) -> Committed {
    let (mut net, _) = BitNet::open_with(&mut *ir, m, &Serial, faults).unwrap();
    for c in cmds {
        run_in_session(&mut net, c).unwrap();
    }
    net.commit().unwrap().1
}

// ---- I1b: parity on the session ----

#[test]
fn balance_on_a_session_is_node_for_node_the_output_of_abc() {
    let reports = check(
        &data_dir(),
        "balance",
        Compare::Isomorphic,
        &session(&["balance"]),
    )
    .unwrap();
    assert!(reports.len() >= 9, "{} rows", reports.len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

/// Every recorded script that has a balance in it runs in one session, the commands one after the
/// other with no commit between them, and is the output of ABC node for node.
#[test]
fn the_scripts_with_a_balance_on_a_session_are_node_for_node_the_output_of_abc() {
    let mut n = 0;
    for g in groups().iter().filter(|g| g.commands.contains(&"balance")) {
        let reports = check(
            &data_dir(),
            &g.pass(),
            Compare::Isomorphic,
            &session(g.commands),
        )
        .unwrap_or_else(|e| panic!("{}: {e}", g.pass()));
        assert_eq!(reports.len(), g.inputs().len());
        for r in &reports {
            assert_eq!(r.verdict, Verdict::Isomorphic, "{} {}", g.pass(), r.name);
            assert_eq!(r.ours, r.reference, "{} {}", g.pass(), r.name);
        }
        n += 1;
    }
    assert!(n >= 3, "{n} scripts");
}

/// The whole script of the worker, balance included, in one session gives the commands one after
/// the other on an `IncAig`.
#[test]
fn the_recipe_in_one_session_is_the_recipe_on_an_incaig() {
    let mut n = 0;
    for (name, aig) in craft_logic::fixtures::balance_inputs() {
        let want = via_inc(
            &from_aig(&aig).unwrap(),
            &craft_logic::recipe::RECIPE_A_COMMANDS,
        )
        .unwrap();
        let (got, ir, m) = via_session_ir(
            &aig,
            &craft_logic::recipe::RECIPE_A_COMMANDS,
            Faults::default(),
        )
        .unwrap();
        committed_ir_is_valid(&ir, m).unwrap();
        assert!(isomorphic(&got, &want), "{name}");
        n += 1;
    }
    assert!(n >= 8, "{n} inputs");
}

// ---- I2 and I8: the function and the order are kept ----

/// One random module through balance, rewrite and balance in one session: the function, the
/// order and the roles are kept. The roles and the live XOR rows of the run, or what broke.
fn random_case(seed: u64, faults: Faults) -> Result<(usize, usize), String> {
    let n = net(seed * 6007, 6, 120, 6, seed.is_multiple_of(2));
    let mut ir = n.ir.clone();
    let done = run_cmds(&mut ir, n.m, &["balance", "rewrite", "balance"], faults);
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
    Ok((n.roles, xors))
}

#[test]
fn random_modules_with_xor_rows_regions_and_roles_keep_their_function_and_have_no_loop() {
    let (mut with_roles, mut xors) = (0, 0);
    for seed in 1..=120_u64 {
        let (roles, x) =
            random_case(seed, Faults::default()).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        with_roles += roles;
        xors += x;
    }
    assert!(
        with_roles > 100 && xors > 100,
        "{with_roles} roles, {xors} XOR rows"
    );
}

// ---- the modules of the cases: a chain, a pinned node, a region, an XOR leaf ----

/// `((((a & b) & c) & d) & e)` in the region of `region`, read by an output; with `pin`, the role
/// `Sum(0)` of region 0 holds the second gate `(a & b) & c`; with `read` false nothing reads the
/// top but the role holds it.
pub(super) struct Chain {
    pub(super) ir: BitIr,
    pub(super) m: BModuleId,
    pub(super) mid: Lit,
    pub(super) top: Lit,
}

pub(super) fn chain(region: Option<u32>, pin: bool, read: bool) -> Chain {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = region.map(DpRegionId::new);
    let g1 = ir.and(m, a, b, r).unwrap();
    let mid = ir.and(m, g1, c, r).unwrap();
    let g3 = ir.and(m, mid, d, r).unwrap();
    let top = ir.and(m, g3, e, r).unwrap();
    if read {
        ir.add_output(m, "o", 0, top).unwrap();
    } else {
        // the module has an output, so the chain is not the whole module
        ir.add_output(m, "o", 0, a).unwrap();
    }
    if pin {
        let held = if read { mid } else { top };
        ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), held)]);
    }
    Chain { ir, m, mid, top }
}

/// Whether `target` is in the cone of `root` (rows read, through the gates).
pub(super) fn in_cone(ir: &BitIr, root: Lit, target: Lit) -> bool {
    let mut seen = BTreeSet::new();
    let mut stack = vec![root.node()];
    while let Some(n) = stack.pop() {
        if n == target.node() {
            return true;
        }
        if !seen.insert(n.raw()) || !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            continue;
        }
        stack.extend(ir.fanins(n).map(craft_bit::Lit::node));
    }
    false
}

pub(super) fn ands(ir: &BitIr, m: BModuleId) -> Vec<craft_bit::NodeId> {
    ir.nodes_of(m)
        .into_iter()
        .filter(|n| ir.is_alive(*n) && ir.node_kind(*n) == NodeKind::And)
        .collect()
}

/// A pinned node is a boundary of a supergate: the role names a node that the output reads.
fn pinned_boundary(f: Faults) -> Result<(), String> {
    let c = chain(Some(0), true, true);
    let mut ir = c.ir.clone();
    let done = run_cmds(&mut ir, c.m, &["balance"], f);
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let roles = roles_of(&ir, c.m);
    ensure(roles.len() == 1, "the role stays")?;
    let held = roles[0].2;
    ensure(ir.is_alive(held.node()), "the role names a live row")?;
    let out = Lit::from_raw(
        ir.port_info(ir.ports_of(c.m)[5]).driver, // the output port follows the five inputs
    );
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
fn a_pinned_node_is_a_boundary_of_a_supergate() {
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

/// The role of a pinned node moves to its image: no role is dropped and it names a live row.
fn roles_move(f: Faults) -> Result<(), String> {
    let c = chain(Some(0), true, true);
    let mut ir = c.ir.clone();
    let done = run_cmds(&mut ir, c.m, &["balance"], f);
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let roles = roles_of(&ir, c.m);
    ensure(roles.len() == 1, "the role stays")?;
    ensure(ir.is_alive(roles[0].2.node()), "the role names a live row")?;
    ensure(roles[0].2 != c.mid, "the role is on the image")?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn the_role_of_a_rebuilt_node_moves_to_its_image() {
    roles_move(Faults::default()).unwrap();
}

#[test]
fn the_fault_rebuild_roles_not_moved_keeps_the_role_on_the_old_node() {
    let f = Faults {
        rebuild_roles_not_moved: true,
        ..Faults::default()
    };
    assert_eq!(roles_move(f), Err("the role names a live row".to_owned()));
}

/// A pinned node that nothing reads gets an image: the role names a live row with its cone.
fn unread_pin(f: Faults) -> Result<(), String> {
    let c = chain(Some(0), true, false);
    let mut ir = c.ir.clone();
    let done = run_cmds(&mut ir, c.m, &["balance"], f);
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let roles = roles_of(&ir, c.m);
    ensure(roles.len() == 1, "the role stays")?;
    ensure(
        ir.is_alive(roles[0].2.node()),
        "the unread pinned node has an image",
    )?;
    ensure(roles[0].2 != c.top, "the role is on the image")?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn an_unread_pinned_node_gets_an_image() {
    unread_pin(Faults::default()).unwrap();
}

#[test]
fn the_fault_rebuild_pins_not_roots_gives_an_unread_pinned_node_no_image() {
    let f = Faults {
        rebuild_pins_not_roots: true,
        ..Faults::default()
    };
    assert_eq!(
        unread_pin(f),
        Err("the unread pinned node has an image".to_owned())
    );
}

/// The gates the rebuild makes take the region of the root they stand for.
fn region_kept(f: Faults) -> Result<(), String> {
    let c = chain(Some(0), false, true);
    let mut ir = c.ir.clone();
    run_cmds(&mut ir, c.m, &["balance"], f);
    let rows = ands(&ir, c.m);
    ensure(rows.len() == 4, "four gates")?;
    ensure(
        rows.iter()
            .all(|n| ir.node_dp_region(*n) == Some(DpRegionId::new(0))),
        "every gate of the rebuild is in the region of its root",
    )?;
    ensure(
        depth_of(&ir, c.m)? < depth_of(&c.ir, c.m)?,
        "the chain is balanced",
    )?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn the_gates_of_a_rebuild_take_the_region_of_their_root() {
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
        Err("every gate of the rebuild is in the region of its root".to_owned())
    );
}

/// An XOR row under a chain is a leaf; it is copied over the images of its operands, and a chain
/// that an XOR row reads is balanced to the operand that the row reads.
#[test]
fn an_xor_row_is_copied_and_its_operands_are_balanced() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    // a chain of five ANDs that the XOR row reads, then the XOR row, then a chain over it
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
    run_cmds(&mut ir, m, &["balance"], Faults::default());
    kept(&before, &ir, m).unwrap();
    let xors = ir
        .nodes_of(m)
        .iter()
        .filter(|n| ir.is_alive(**n) && ir.node_kind(**n) == NodeKind::Xor)
        .count();
    assert_eq!(xors, 1, "the row is copied once");
    assert!(
        depth_of(&ir, m).unwrap() < depth_of(&before, m).unwrap(),
        "{} against {}",
        depth_of(&ir, m).unwrap(),
        depth_of(&before, m).unwrap()
    );
}

// ---- Abc_AigCleanup: unread logic is deleted first, XOR rows too ----

/// A random module with XOR rows and unread gates, no roles: after the command no gate is left
/// that nothing reads.
fn dead_xor_case(seed: u64, cmd: &str, f: Faults) -> Result<(usize, usize), String> {
    let n = net(seed * 6007, 6, 150, 6, false);
    let unread = unread_unpinned(&n.ir, n.m);
    let xors =
        n.ir.nodes_of(n.m)
            .iter()
            .filter(|x| n.ir.is_alive(**x) && n.ir.node_kind(**x) == NodeKind::Xor)
            .count();
    ensure(unread > 0 && xors > 0, "the case has no dead logic")?;
    let mut ir = n.ir.clone();
    run_cmds(&mut ir, n.m, &[cmd], f);
    ensure(
        unread_unpinned(&ir, n.m) == 0,
        "an unread gate is left after the command",
    )?;
    kept(&n.ir, &ir, n.m)?;
    Ok((unread, live_gates(&n.ir, n.m) - live_gates(&ir, n.m)))
}

#[test]
fn balance_and_rewrite_delete_unread_gates_first_xor_rows_too() {
    let mut removed = 0;
    for (seed, cmd) in (1..=20_u64).flat_map(|s| ["balance", "rewrite"].map(|c| (s, c))) {
        let (dead, gone) = dead_xor_case(seed, cmd, Faults::default())
            .unwrap_or_else(|e| panic!("seed {seed} {cmd}: {e}"));
        assert!(
            gone >= dead,
            "seed {seed}: {gone} gates gone, {dead} unread"
        );
        removed += gone;
    }
    assert!(removed > 200, "{removed} gates removed");
}

/// `Abc_AigCleanup` on its own, in the session before any renumbering (every command ends with
/// one, which would drop an unread row too): no gate is left that nothing reads, an XOR row
/// included. Returns the number of unread gates left.
fn unread_after_cleanup(seed: u64, f: Faults) -> Result<usize, String> {
    use craft_logic::{Edit, Fanouts, Network};
    let n = net(seed * 6007, 6, 150, 6, false);
    let mut ir = n.ir.clone();
    let (mut s, _) = BitNet::open_with(&mut ir, n.m, &Serial, f).unwrap();
    let unread = |s: &BitNet<&mut BitIr>| {
        (0..s.num_ids())
            .filter(|&id| s.num_fanouts(id) == 0 && s.gate_of(id).is_some())
            .count()
    };
    ensure(unread(&s) > 0, "the case has no dead logic")?;
    s.cleanup();
    Ok(unread(&s))
}

#[test]
fn cleanup_deletes_every_unread_gate_xor_rows_included() {
    for seed in 1..=20_u64 {
        assert_eq!(
            unread_after_cleanup(seed, Faults::default()),
            Ok(0),
            "{seed}"
        );
    }
}

#[test]
fn the_fault_cleanup_skips_xor_leaves_an_unread_xor_row() {
    let f = Faults {
        cleanup_skips_xor: true,
        ..Faults::default()
    };
    // with the fault the unread XOR rows stay: some seed leaves one
    let left: Vec<usize> = (1..=20_u64)
        .map(|seed| unread_after_cleanup(seed, f).unwrap())
        .collect();
    assert!(left.iter().filter(|&&n| n > 0).count() >= 15, "{left:?}");
}

/// On a module of AND gates only with dead logic the command gives what ABC gives on the live
/// graph.
#[test]
fn balance_matches_abc_on_the_live_graph_of_a_module_with_dead_logic() {
    for seed in 1..=10_u64 {
        let (mut ir, m, clean) = dead_and_net(seed, 150, 75);
        let want = via_inc(&from_aig(&clean).unwrap(), &["balance"]).unwrap();
        run_cmds(&mut ir, m, &["balance"], Faults::default());
        committed_ir_is_valid(&ir, m).unwrap();
        let got = from_aig(&craft_bit::aiger::module_to_aig(&ir, m).unwrap()).unwrap();
        assert!(isomorphic(&got, &want), "seed {seed}");
    }
}

// ---- I7: the same result at 1, 8 and 16 threads ----

#[test]
fn the_result_is_the_same_at_1_8_and_16_threads() {
    let n = net(77 * 6007, 12, 2000, 40, true);
    let run = |threads: usize| {
        let mut ir = n.ir.clone();
        ir.unshare();
        let m = n.m;
        if threads == 1 {
            let (mut s, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
            run_in_session(&mut s, "balance").unwrap();
            run_in_session(&mut s, "rewrite").unwrap();
            run_in_session(&mut s, "balance").unwrap();
            s.commit_with(&Serial).unwrap();
        } else {
            run_at(threads, || {
                let (mut s, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
                run_in_session(&mut s, "balance").unwrap();
                run_in_session(&mut s, "rewrite").unwrap();
                run_in_session(&mut s, "balance").unwrap();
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

/// The rows the probes counted and the bytes of the session for a balance of module `m`, in an IR
/// that holds a module `b` of `others` gates before it, so the global ids of `m` depend on
/// `others`.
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
    run_in_session(&mut s, "balance").unwrap();
    let bytes: u64 = s.footprint().iter().map(|(_, b)| b.used).sum();
    s.commit().unwrap();
    (ir.probes().rows.get(), bytes)
}

#[test]
fn a_balance_of_one_module_visits_no_row_of_another_and_its_memory_follows_its_own_nodes() {
    let small = work(20);
    let big = work(4000);
    assert_eq!(small, big);
    let (rows, bytes) = small;
    assert!(rows > 0 && bytes > 0, "{rows} {bytes}");
}
