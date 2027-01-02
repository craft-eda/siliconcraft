//! The rules of `&dc2` and the steps of its script on the session of a Bit IR module: roles and
//! pins, region tags, XOR rows, the order of the outputs and the numbering of ABC's objects. Each
//! rule has a fault of `Faults` that a test turns on and sees fail with its message.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Committed, Lit, NodeKind};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_logic::algo::aigmffc::AigMffc;
use craft_logic::dar::{DarStep, dar_step_in};
use craft_logic::inc::IncAig;
use craft_logic::parity::run_in_session;
use craft_logic::prelude::*;
use craft_logic::{BitNet, Faults, LocalLit, OutSlot, Prov, Reader};

use super::rewrite_session::{ensure, kept, net, roles_of, unread_unpinned};

/// The commands in one session on `ir`, then the commit.
fn run_cmds(ir: &mut BitIr, m: BModuleId, cmds: &[&str], faults: Faults) -> Committed {
    let (mut net, _) = BitNet::open_with(&mut *ir, m, &Serial, faults).unwrap();
    for c in cmds {
        run_in_session(&mut net, c).unwrap();
    }
    net.commit().unwrap().1
}

fn xor_rows(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .iter()
        .filter(|x| ir.is_alive(**x) && ir.node_kind(**x) == NodeKind::Xor)
        .count()
}

// ---- I2 and I8: the function, the order and the roles are kept ----

/// One random module through the commands: the function, the order and the roles are kept. The
/// roles and the live XOR rows of the run, or what broke.
fn random_case(seed: u64, cmds: &[&str], faults: Faults) -> Result<(usize, usize), String> {
    let n = net(seed * 6007, 6, 120, 6, seed.is_multiple_of(2));
    let mut ir = n.ir.clone();
    let done = run_cmds(&mut ir, n.m, cmds, faults);
    kept(&n.ir, &ir, n.m)?;
    ensure(done.roles_dropped == 0, "a role is dropped")?;
    ensure(roles_of(&ir, n.m).len() == n.roles, "a role is lost")?;
    for (_, _, l) in roles_of(&ir, n.m) {
        ensure(ir.is_alive(l.node()), "a role names a dead row")?;
    }
    ensure(
        unread_unpinned(&ir, n.m) == 0,
        "an unread gate is left after the command",
    )?;
    Ok((n.roles, xor_rows(&ir, n.m)))
}

#[test]
fn random_modules_with_xor_rows_regions_and_roles_keep_their_function_and_have_no_loop() {
    let lists: [&[&str]; 4] = [
        &["&dc2"],
        &["&dc2 -l"],
        &[
            "Dar_ManRewrite",
            "Dar_ManRefactor",
            "Dar_ManBalance",
            "Dar_ManRewrite -z",
            "Dar_ManRefactor -z",
        ],
        &["balance", "&dc2", "rewrite", "&dc2"],
    ];
    for cmds in lists {
        let (mut with_roles, mut xors) = (0, 0);
        for seed in 1..=60_u64 {
            let (roles, x) = random_case(seed, cmds, Faults::default())
                .unwrap_or_else(|e| panic!("{cmds:?} seed {seed}: {e}"));
            with_roles += roles;
            xors += x;
        }
        assert!(
            with_roles > 50 && xors > 50,
            "{cmds:?}: {with_roles} roles, {xors} XOR rows"
        );
    }
}

// ---- the modules of the cases ----

fn ands(ir: &BitIr, m: BModuleId) -> Vec<craft_bit::NodeId> {
    ir.nodes_of(m)
        .into_iter()
        .filter(|n| ir.is_alive(*n) && ir.node_kind(*n) == NodeKind::And)
        .collect()
}

/// Whether a gate of `region` reads one of `nodes`.
fn region_reads(ir: &BitIr, m: BModuleId, region: u32, nodes: &[Lit]) -> bool {
    ands(ir, m).into_iter().any(|g| {
        ir.node_dp_region(g) == Some(DpRegionId::new(region))
            && ir
                .fanins(g)
                .iter()
                .any(|f| nodes.iter().any(|n| n.node() == f.node()))
    })
}

/// `g1 = a & b` in region 0, `g2 = g1 & c` and `h = g2 & d` in region 1; `h` is the output.
fn two_regions() -> (BitIr, BModuleId, [Lit; 4]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let (r0, r1) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let g1 = ir.and(m, ins[0], ins[1], r0).unwrap();
    let g2 = ir.and(m, g1, ins[2], r1).unwrap();
    let h = ir.and(m, g2, ins[3], r1).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    (ir, m, ins)
}

/// A cut of the rewriting does not cross a region. `g1 = a & b` in region 0 is read by an output;
/// `p = g1 & c` and `g2 = p & a` are in region 1 (`g2` is an output), and so is `r = a & b`
/// (an output). The cut `{a, b, c}` of `g2` has the function `a & b & c` and its cone is `p` and
/// `g2` (`g1` has a reader outside); `r` makes `(a & b) & c` cost one gate, so with the cut across
/// the region `g2` is made again over `r`. Without it the cuts of `g2` have `g1` as a leaf and no
/// gate of region 1 reads `r`.
fn cuts_stay(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let (r0, r1) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let g1 = ir.and(m, a, b, r0).unwrap();
    let p = ir.and(m, g1, c, r1).unwrap();
    let g2 = ir.and(m, p, a, r1).unwrap();
    let r = ir.and(m, a, b, r1).unwrap();
    ir.add_output(m, "o", 0, g1).unwrap();
    ir.add_output(m, "q", 1, g2).unwrap();
    ir.add_output(m, "s", 2, r).unwrap();
    let before = ir.clone();
    run_cmds(&mut ir, m, &["Dar_ManRewrite -z"], f);
    // the gates of region 1 that read both inputs `a` and `b`: copies of `r`
    let in1: Vec<_> = ands(&ir, m)
        .into_iter()
        .filter(|n| ir.node_dp_region(*n) == Some(DpRegionId::new(1)))
        .collect();
    let copies: Vec<_> = in1
        .iter()
        .filter(|n| ir.fanins(**n).iter().any(|l| l.node() == b.node()))
        .map(|n| n.raw())
        .collect();
    ensure(
        in1.iter().all(|n| {
            ir.fanins(*n)
                .iter()
                .all(|l| !copies.contains(&l.node().raw()))
        }),
        "no cut of the rewriting crosses into the region of g1",
    )?;
    kept(&before, &ir, m)
}

#[test]
fn a_cut_of_the_dar_rewriting_stays_in_its_region() {
    cuts_stay(Faults::default()).unwrap();
}

#[test]
fn the_fault_dar_cuts_across_tags_lets_a_cut_cross() {
    let f = Faults {
        dar_cuts_across_tags: true,
        ..Faults::default()
    };
    assert_eq!(
        cuts_stay(f),
        Err("no cut of the rewriting crosses into the region of g1".to_owned())
    );
}

/// The cone that a refactoring frees and the support it reads stop at a region.
fn cone_stays(f: Faults) -> Result<(), String> {
    let (mut ir, m, ins) = two_regions();
    let before = ir.clone();
    run_cmds(&mut ir, m, &["Dar_ManRefactor -z"], f);
    ensure(
        !region_reads(&ir, m, 1, &ins[..2]),
        "the cone of the refactoring does not go into the region of g1",
    )?;
    kept(&before, &ir, m)
}

#[test]
fn the_cone_of_the_dar_refactoring_stays_in_its_region() {
    cone_stays(Faults::default()).unwrap();
}

#[test]
fn the_fault_mffc_across_tags_lets_the_cone_cross_a_region() {
    let f = Faults {
        mffc_across_tags: true,
        ..Faults::default()
    };
    assert_eq!(
        cone_stays(f),
        Err("the cone of the refactoring does not go into the region of g1".to_owned())
    );
}

/// The gates a step makes take the tag of the root they stand for.
fn tags_kept(cmd: &str, f: Faults) -> Result<(), String> {
    let (mut ir, m, _) = two_regions();
    let before = ir.clone();
    run_cmds(&mut ir, m, &[cmd], f);
    let rows = ands(&ir, m);
    ensure(!rows.is_empty(), "gates are left")?;
    ensure(
        rows.iter().all(|n| ir.node_dp_region(*n).is_some()),
        "every gate of the module is in a region",
    )?;
    kept(&before, &ir, m)
}

#[test]
fn the_gates_a_step_makes_take_the_region_of_their_root() {
    for cmd in [
        "Dar_ManRewrite -z",
        "Dar_ManRefactor -z",
        "Dar_ManBalance",
        "&dc2",
    ] {
        tags_kept(cmd, Faults::default()).unwrap_or_else(|e| panic!("{cmd}: {e}"));
    }
}

#[test]
fn the_fault_build_in_tag0_makes_the_rewritten_gates_leave_their_region() {
    let f = Faults {
        build_in_tag0: true,
        ..Faults::default()
    };
    assert_eq!(
        tags_kept("Dar_ManRewrite -z", f),
        Err("every gate of the module is in a region".to_owned())
    );
}

#[test]
fn the_fault_rebuild_tag_lost_makes_the_balanced_gates_leave_their_region() {
    let f = Faults {
        rebuild_tag_lost: true,
        ..Faults::default()
    };
    assert_eq!(
        tags_kept("Dar_ManBalance", f),
        Err("every gate of the module is in a region".to_owned())
    );
}

// ---- pins: roots, boundaries and takeovers ----

/// An unread pinned node is no root of the rewriting and the refactoring: the role stays.
fn unread_root(step: DarStep, f: Faults) -> Result<(), String> {
    // `top = (a & b) & (a & c)` holds the role and nothing reads it; the cone has three gates on
    // three leaves where two do
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = Some(DpRegionId::new(0));
    let g1 = ir.and(m, a, b, r).unwrap();
    let g2 = ir.and(m, a, c, r).unwrap();
    let top = ir.and(m, g1, g2, r).unwrap();
    let other = ir.and(m, d, a, None).unwrap();
    ir.add_output(m, "o", 0, other).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), top)]);
    let before = ir.clone();
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    // without levels: the unread node is above the largest level of the outputs
    dar_step_in(&mut net, step, false, false);
    net.commit().unwrap();
    // the copy that follows the step gives the node an image: the role is on a node with the cone
    // it had, and a step that took it as a root would have saved a gate
    ensure(
        ir.arith_ports(m, DpRegionId::new(0)).len() == 1
            && ands(&ir, m).len() == ands(&before, m).len(),
        "an unread pinned node is not a root",
    )?;
    kept(&before, &ir, m)
}

#[test]
fn an_unread_pinned_node_is_not_a_root_of_the_dar_steps() {
    unread_root(DarStep::Rewrite, Faults::default()).unwrap();
    unread_root(DarStep::Refactor, Faults::default()).unwrap();
}

#[test]
fn the_fault_visit_unread_roots_fails_the_dar_root_rule() {
    let f = Faults {
        visit_unread_roots: true,
        ..Faults::default()
    };
    assert_eq!(
        unread_root(DarStep::Rewrite, f),
        Err("an unread pinned node is not a root".to_owned())
    );
    assert_eq!(
        unread_root(DarStep::Refactor, f),
        Err("an unread pinned node is not a root".to_owned())
    );
}

/// `((((a & b) & c) & d) & e)` in region 0, read by an output; the role `Sum(0)` holds the second
/// gate; with `read` false nothing reads the top but the role holds it.
struct Chain {
    ir: BitIr,
    m: BModuleId,
    mid: Lit,
    top: Lit,
}

fn chain(read: bool) -> Chain {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = Some(DpRegionId::new(0));
    let g1 = ir.and(m, a, b, r).unwrap();
    let mid = ir.and(m, g1, c, r).unwrap();
    let g3 = ir.and(m, mid, d, r).unwrap();
    let top = ir.and(m, g3, e, r).unwrap();
    // the module has an output of its own, so the chain is not the whole module
    ir.add_output(m, "o", 0, if read { top } else { a })
        .unwrap();
    let held = if read { mid } else { top };
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), held)]);
    Chain { ir, m, mid, top }
}

fn in_cone(ir: &BitIr, root: Lit, target: Lit) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    let mut stack = vec![root.node()];
    while let Some(n) = stack.pop() {
        if n == target.node() {
            return true;
        }
        if !seen.insert(n.raw()) || !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            continue;
        }
        stack.extend(ir.fanins(n).map(Lit::node));
    }
    false
}

/// A node a role holds is a boundary of a supergate of the balance: the node of the role is in
/// the cone of the output and the chain is balanced.
fn pinned_boundary(f: Faults) -> Result<(), String> {
    let c = chain(true);
    let mut ir = c.ir.clone();
    let done = run_cmds(&mut ir, c.m, &["Dar_ManBalance"], f);
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let roles = roles_of(&ir, c.m);
    ensure(roles.len() == 1, "the role stays")?;
    let held = roles[0].2;
    ensure(ir.is_alive(held.node()), "the role names a live row")?;
    let out = Lit::from_raw(ir.port_info(ir.ports_of(c.m)[5]).driver);
    ensure(
        in_cone(&ir, out, held),
        "the node of the role is in the cone of the output",
    )?;
    ensure(held != c.mid, "the role is on the image")?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn a_pinned_node_is_a_boundary_of_a_supergate_of_the_dar_balance() {
    pinned_boundary(Faults::default()).unwrap();
}

#[test]
fn the_fault_balance_pins_not_boundary_leaves_the_role_out_of_the_dar_cone() {
    let f = Faults {
        balance_pins_not_boundary: true,
        ..Faults::default()
    };
    assert_eq!(
        pinned_boundary(f),
        Err("the node of the role is in the cone of the output".to_owned())
    );
}

/// The role of a rebuilt node moves to its image.
fn roles_move(f: Faults) -> Result<(), String> {
    let c = chain(true);
    let mut ir = c.ir.clone();
    let done = run_cmds(&mut ir, c.m, &["Dar_ManBalance"], f);
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let roles = roles_of(&ir, c.m);
    ensure(roles.len() == 1, "the role stays")?;
    ensure(ir.is_alive(roles[0].2.node()), "the role names a live row")?;
    kept(&c.ir, &ir, c.m)
}

#[test]
fn the_role_of_a_node_of_the_dar_balance_moves_to_its_image() {
    roles_move(Faults::default()).unwrap();
}

#[test]
fn the_fault_rebuild_roles_not_moved_keeps_the_role_on_the_old_node_in_the_dar_balance() {
    let f = Faults {
        rebuild_roles_not_moved: true,
        ..Faults::default()
    };
    assert_eq!(roles_move(f), Err("the role names a live row".to_owned()));
}

/// A pinned node that nothing reads gets an image.
fn unread_pin(f: Faults) -> Result<(), String> {
    let c = chain(false);
    let mut ir = c.ir.clone();
    let done = run_cmds(&mut ir, c.m, &["Dar_ManBalance"], f);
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
fn an_unread_pinned_node_gets_an_image_in_the_dar_balance() {
    unread_pin(Faults::default()).unwrap();
}

#[test]
fn the_fault_rebuild_pins_not_roots_gives_an_unread_pinned_node_no_image_in_the_dar_balance() {
    let f = Faults {
        rebuild_pins_not_roots: true,
        ..Faults::default()
    };
    assert_eq!(
        unread_pin(f),
        Err("the unread pinned node has an image".to_owned())
    );
}

// ---- a pinned root is not replaced across regions ----

/// `r = L & (L | x)` with `r` and the OR in region 0 and `L` in region 1; the function of `r` is
/// `L`, so the rewriting finds the cut `{L}`. `r` holds a role when `pinned`. The row of the role
/// afterwards, or what is wrong.
fn across(f: Faults, pinned: bool) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, x] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let (t, u) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let l = ir.and(m, a, b, u).unwrap();
    let or = ir.and(m, l.not(), x.not(), t).unwrap().not();
    let r = ir.and(m, l, or, t).unwrap();
    ir.add_output(m, "o", 0, r).unwrap();
    // `L` is in use elsewhere, so the replacement of `r` by it is a buffer and not a merge into `r`
    ir.add_output(m, "p", 1, l).unwrap();
    if pinned {
        ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), r)]);
    }
    let before = ir.clone();
    run_cmds(&mut ir, m, &["Dar_ManRewrite"], f);
    if pinned {
        let role = roles_of(&ir, m)[0].2;
        ensure(
            ir.node_dp_region(role.node()) == Some(DpRegionId::new(0)),
            "a root that holds a role is not replaced by a node of another region",
        )?;
    } else {
        // nothing holds the root: it is replaced by the node of the other region, and the cone
        // of region 0 is freed
        ensure(
            ands(&ir, m).len() == 1,
            "a root without a role is replaced by a node of another region",
        )?;
    }
    kept(&before, &ir, m)
}

#[test]
fn a_pinned_root_is_not_replaced_by_a_node_of_another_region_in_the_dar_rewriting() {
    across(Faults::default(), true).unwrap();
    across(Faults::default(), false).unwrap();
}

#[test]
fn the_fault_pinned_root_across_tags_lets_the_dar_rewriting_move_the_role() {
    let f = Faults {
        pinned_root_across_tags: true,
        ..Faults::default()
    };
    assert_eq!(
        across(f, true),
        Err("a root that holds a role is not replaced by a node of another region".to_owned())
    );
}

// ---- a buffer of the Aig package is replaced in the region of its reader ----

/// `p = a & b` and `q = a & c` are in no region, `y = p & d` and `x = p ^ e` are in region 0;
/// `p` is replaced by `q` (a node in use, so `p` becomes a buffer that is pushed through `y` and
/// `x`). The gates that took their place are in region 0 and read `q`.
fn buffer_readers(xor: bool, f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = Some(DpRegionId::new(0));
    let p = ir.and(m, a, b, None).unwrap();
    let q = ir.and(m, a, c, None).unwrap();
    let y = ir.and(m, p, d, r).unwrap();
    let x = ir.xor(m, p, e, r).unwrap();
    // a gate in no region that equals the one that replaces `y`: a lookup in tag 0 finds it
    let w = ir.and(m, q, d, None).unwrap();
    for (k, l) in [q, y, x, w].into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    let (pn, qn) = (p.node().raw(), q.node().raw());
    net.aig_replace(pn, craft_logic::LocalLit::new(qn, false), false);
    net.commit().unwrap();
    let region_of = |k: NodeKind| {
        ir.nodes_of(m)
            .into_iter()
            .filter(|n| ir.is_alive(*n) && ir.node_kind(*n) == k)
            .map(|n| (ir.node_dp_region(n), ir.fanins(n)))
            .collect::<Vec<_>>()
    };
    if xor {
        let xors = region_of(NodeKind::Xor);
        ensure(xors.len() == 1, "one XOR row is left")?;
        ensure(
            xors[0].0 == Some(DpRegionId::new(0)),
            "the XOR row that reads the buffer is made again in its region",
        )?;
        ensure(
            xors[0].1.iter().any(|l| l.node() == q.node()),
            "the XOR row reads the driver of the buffer",
        )
    } else {
        let in_region = region_of(NodeKind::And)
            .into_iter()
            .filter(|(r, _)| *r == Some(DpRegionId::new(0)))
            .count();
        ensure(
            in_region == 1,
            "the gate that reads the buffer is made again in its region",
        )
    }
}

#[test]
fn the_readers_of_a_buffer_are_made_again_in_their_region() {
    buffer_readers(false, Faults::default()).unwrap();
    buffer_readers(true, Faults::default()).unwrap();
}

#[test]
fn the_fault_buffer_gate_in_tag0_makes_the_gate_of_a_reader_leave_its_region() {
    let f = Faults {
        buffer_gate_in_tag0: true,
        ..Faults::default()
    };
    assert_eq!(
        buffer_readers(false, f),
        Err("the gate that reads the buffer is made again in its region".to_owned())
    );
    assert_eq!(
        buffer_readers(true, f),
        Err("the XOR row that reads the buffer is made again in its region".to_owned())
    );
}

/// `r` in region 0 is replaced by `L` in region 1 that only a role holds (nothing reads it, so
/// the Aig package would merge it into `r`): the role stays in region 1.
fn merge_region(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let (t, u) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let l = ir.and(m, a, b, u).unwrap();
    let r = ir.and(m, c, d, t).unwrap();
    ir.add_output(m, "o", 0, r).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(1), vec![(Role::Sum(0), l)]);
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    net.aig_replace(
        r.node().raw(),
        craft_logic::LocalLit::new(l.node().raw(), false),
        false,
    );
    net.commit().unwrap();
    let role = roles_of(&ir, m)[0].2;
    ensure(
        ir.node_dp_region(role.node()) == Some(DpRegionId::new(1)),
        "a node of another region is not merged into the node it replaces",
    )
}

#[test]
fn a_node_of_another_region_is_not_merged_into_the_node_it_replaces() {
    merge_region(Faults::default()).unwrap();
}

#[test]
fn the_fault_merge_across_tags_moves_the_role_into_the_region_of_the_old_node() {
    let f = Faults {
        merge_across_tags: true,
        ..Faults::default()
    };
    assert_eq!(
        merge_region(f),
        Err("a node of another region is not merged into the node it replaces".to_owned())
    );
}

// ---- the outputs and the numbering of the objects of ABC's AIG ----

/// `x = a & b`, `y = x & c`; the outputs are `x`, `y`, and `x` again complemented.
fn outputs_net() -> IncAig {
    let mut g = IncAig::new(3);
    let (a, b, c) = (g.input(0), g.input(1), g.input(2));
    let x = g.and(a, b);
    let y = g.and(x, c);
    g.push_output(x);
    g.push_output(y);
    g.push_output(x.not());
    g
}

/// `Aig_ManDupDfs` makes each output right after its cone: the readers of the first gate are the
/// output of the cone that ends in it and then the gate of the next cone.
fn reader_order(f: Faults) -> Result<(), String> {
    let mut g = outputs_net();
    g.aux_mut().faults = f;
    g.aig_dup_dfs();
    let x = g.output(0);
    let want = [Reader::Out(OutSlot(0)), Reader::Gate(g.output(1).node())];
    let got: Vec<Reader> = g.fanouts(x.node()).iter().take(2).collect();
    ensure(
        got == want,
        "the output of a cone is a reader before the gates of the cones after it",
    )
}

#[test]
fn an_output_is_a_reader_right_after_its_cone() {
    reader_order(Faults::default()).unwrap();
}

#[test]
fn the_fault_dup_outputs_at_end_puts_the_outputs_after_the_gates() {
    let f = Faults {
        dup_outputs_at_end: true,
        ..Faults::default()
    };
    assert_eq!(
        reader_order(f),
        Err("the output of a cone is a reader before the gates of the cones after it".to_owned())
    );
}

/// How many of the rows of `&dc2` are not the output of ABC node for node on an `IncAig` that has
/// the faults `f`.
fn dc2_rows_off(f: Faults) -> usize {
    use craft_logic::dar::{Dc2Params, dc2_in};
    use craft_logic::net::from_aig;
    use craft_logic::parity::{data_dir, read_aig, rows};
    let mut off = 0;
    for row in rows(&data_dir(), "dc2").unwrap() {
        let input = from_aig(&read_aig(&row.input).unwrap()).unwrap();
        let want = from_aig(&read_aig(&row.expected).unwrap()).unwrap();
        let mut a = input;
        a.aux_mut().faults = f;
        dc2_in(&mut a, Dc2Params::default());
        off += usize::from(!craft_logic::isomorphic(&a, &want));
    }
    off
}

/// The rows of `&dc2` do not tell the order of the output readers: no row changes with the
/// outputs at the end. (The rule is the one of the source; the test above is its evidence.)
#[test]
fn the_order_of_the_output_readers_does_not_change_a_row_of_dc2() {
    assert_eq!(dc2_rows_off(Faults::default()), 0);
    let f = Faults {
        dup_outputs_at_end: true,
        ..Faults::default()
    };
    assert_eq!(dc2_rows_off(f), 0);
}

/// A balance that makes a gate and deletes it leaves a gap in the numbering of ABC's objects: the
/// ids of the gates after it stay where they were, as the ids of `Aig_Man_t` do.
fn gap_numbering(f: Faults) -> Result<(), String> {
    let mut g = IncAig::new(3);
    let (a, b, c) = (g.input(0), g.input(1), g.input(2));
    let x = g.and(a, b);
    g.push_output(x);
    g.aux_mut().faults = f;
    let first = g.begin_rebuild();
    // a gate made and not read, then the gate that stands for `x`
    let dead = g.and_prov(a, c, Prov::default());
    let n = g.and_prov(a, b, Prov::default());
    let mut image: Vec<Option<LocalLit>> = vec![None; first as usize];
    image[0] = Some(LocalLit::FALSE);
    for i in 0..3 {
        image[g.input_node(i) as usize] = Some(g.input(i));
    }
    image[x.node() as usize] = Some(n);
    g.finish_rebuild(first, &image, &[]);
    ensure(
        !g.is_live(dead.node()) || dead.node() == n.node(),
        "the gate is deleted",
    )?;
    // the constant, three inputs, then `n` at id 4; the output is numbered after the inputs
    // (`Abc_NtkReassignIds` of the commit) and the deleted gate has its number
    ensure(
        g.output(0).node() == 4,
        "the gate is the first after the inputs",
    )?;
    ensure(
        g.abc_id(4) == 6,
        "the number of the gate counts the output and the deleted object before it",
    )
}

#[test]
fn a_deleted_gate_of_a_rebuild_keeps_its_number_among_the_objects_of_abc() {
    gap_numbering(Faults::default()).unwrap();
}

#[test]
fn the_fault_ghosts_not_kept_closes_the_gap() {
    let f = Faults {
        ghosts_not_kept: true,
        ..Faults::default()
    };
    assert_eq!(
        gap_numbering(f),
        Err("the number of the gate counts the output and the deleted object before it".to_owned())
    );
}

/// The numbering of the gaps is the one of the source; no recorded row of `&dc2` is sensitive to it
/// (the signature of a cut hashes the number modulo 32, and the rows are small), so it is held by
/// the test above and not by a row.
#[test]
fn closing_the_gaps_of_the_rebuilds_changes_no_recorded_row_of_dc2() {
    let f = Faults {
        ghosts_not_kept: true,
        ..Faults::default()
    };
    assert_eq!(dc2_rows_off(f), 0);
}

// ---- I7: the same result at 1, 8 and 16 threads ----

#[test]
fn the_result_is_the_same_at_1_8_and_16_threads() {
    use craft_kernel::run_at;
    use craft_logic::KernelPar;
    let n = net(77 * 6007, 12, 600, 20, true);
    let run = |threads: usize| {
        let mut ir = n.ir.clone();
        ir.unshare();
        let m = n.m;
        if threads == 1 {
            let (mut s, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
            run_in_session(&mut s, "&dc2").unwrap();
            s.commit_with(&Serial).unwrap();
        } else {
            run_at(threads, || {
                let (mut s, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
                run_in_session(&mut s, "&dc2").unwrap();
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

/// The rows the probes counted and the bytes of the session for `&dc2` of module `m`, in an IR
/// that holds a module of `others` gates before it, so the global ids of `m` depend on `others`.
fn work(others: usize) -> (u64, u64) {
    use super::apply::Rng;
    use super::rewrite_session::net_in;
    use craft_bit::Probes;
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
    run_in_session(&mut s, "&dc2").unwrap();
    let bytes: u64 = s.footprint().iter().map(|(_, b)| b.used).sum();
    s.commit().unwrap();
    (ir.probes().rows.get(), bytes)
}

#[test]
fn a_dc2_of_one_module_visits_no_row_of_another_and_its_memory_follows_its_own_nodes() {
    let small = work(20);
    let big = work(4000);
    assert_eq!(small, big);
    let (rows, bytes) = small;
    assert!(rows > 0 && bytes > 0, "{rows} {bytes}");
}

// ---- the cone walk stops at a pinned node ----

/// `g = a & b` holds a role, `h = g & c` reads it and is the root: the cone of `h` that its
/// replacement frees does not hold `g`.
fn pinned_cone_size(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), g)]);
    let (net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    ensure(
        AigMffc::new().label(&net, h.node().raw(), &[]) == 1,
        "a pinned node is not in the cone that a replacement frees",
    )?;
    let (size, supp) = AigMffc::new().supp(&net, h.node().raw(), 0);
    ensure(
        size == 1 && supp.contains(&g.node().raw()),
        "a pinned node is a leaf of the support",
    )
}

#[test]
fn the_cone_of_the_dar_package_stops_at_a_pinned_node() {
    pinned_cone_size(Faults::default()).unwrap();
}

#[test]
fn the_fault_mffc_through_pins_puts_a_pinned_node_in_the_cone() {
    let f = Faults {
        mffc_through_pins: true,
        ..Faults::default()
    };
    assert_eq!(
        pinned_cone_size(f),
        Err("a pinned node is not in the cone that a replacement frees".to_owned())
    );
}

// ---- no recursion over the depth of the network ----

/// A linear chain of 100000 XOR rows through the balance of the `dar` package on a thread whose
/// stack is 1 MiB: a recursion over the rows would need about ten times that.
#[test]
fn a_chain_of_100000_xor_rows_does_not_use_the_stack() {
    let run = || {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let ins = [0, 1].map(|i| ir.add_input(m, "i", i).unwrap());
        let mut x = ir.xor(m, ins[0], ins[1], None).unwrap();
        for k in 0..100_000 {
            x = ir.xor(m, x, ins[k % 2], None).unwrap();
        }
        ir.add_output(m, "o", 0, x).unwrap();
        let before = ir.clone();
        run_cmds(&mut ir, m, &["Dar_ManBalance"], Faults::default());
        (xor_rows(&before, m), xor_rows(&ir, m))
    };
    let (before, after) = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
    assert!(before >= 100_000, "{before} rows");
    assert!(
        after >= 100_000,
        "{after} rows left: the chain is copied row by row"
    );
}

/// A subgraph with a node over the root itself is never chosen, so a replacement of the root never
/// reads a library node that hashes to the root. `r = a & b` is evaluated over the leaves `a`,
/// `b`, `y` with the table `a & b & y` (a table that does not hold for `r`, as after an edit of
/// the wave), and `t = r & y` exists, a reader of `r`. The subgraph `(a & b) & y` has the node
/// `a & b`, which is `r`; the rule of `assign_nums` (`darLib.c:848`) does not look up a node that
/// has the root as an operand, so the output is not found as `t`, which would give the replacement
/// of `r` by its own reader a gain of 1 or more (a loop). Without the rule the evaluation keeps a
/// subgraph with a gain of 0 or more.
#[test]
fn a_subgraph_over_the_root_is_never_chosen() {
    use craft_logic::dar_lib::{Best, Eval, Query};
    let mut g = IncAig::new(3);
    let (a, b, y) = (g.input(0), g.input(1), g.input(2));
    let r = g.and(a, b);
    g.add_output(r);
    let t = g.and(r, y);
    g.add_output(t);
    let q = Query {
        root: r.node(),
        leaves: [a.node(), b.node(), y.node(), 0],
        truth: 0xAAAA & 0xCCCC & 0xF0F0,
        required: 10_000,
        use_zeros: true,
    };
    let mut best = Best::new(0);
    Eval::new().eval(&g, &mut AigMffc::new(), &q, &mut best);
    assert!(best.gain < 0, "a subgraph over the root was kept: {best:?}");
}
