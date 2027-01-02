//! `rewrite` on the session of a Bit IR module: the result is that of the `IncAig` port node for
//! node, the function of the module is kept, roles move with their node, the result is the same
//! at any thread count, `rewrite -l` does not raise the depth, and the work follows the module.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_logic::fixtures::rewrite_inputs;
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::via_inc;
use craft_logic::parity::{Compare, Verdict, check, data_dir, via_session_ir, via_session_with};
use craft_logic::prelude::*;
use craft_logic::script_cases::groups;
use craft_logic::{BitNet, Faults, KernelPar, NetError, isomorphic};

fn session(
    cmds: &'static [&'static str],
) -> impl Fn(&craft_aiger::Aig) -> Result<IncAig, NetError> {
    move |aig| {
        let (x, ir, m) = via_session_ir(aig, cmds, Faults::default())?;
        committed_ir_is_valid(&ir, m).map_err(NetError)?;
        Ok(x)
    }
}

// ---- I1b: parity on the session ----

#[test]
fn rewrite_on_a_session_is_node_for_node_the_output_of_abc() {
    let reports = check(
        &data_dir(),
        "rewrite",
        Compare::Isomorphic,
        &session(&["rewrite"]),
    )
    .unwrap();
    assert_eq!(reports.len(), rewrite_inputs().len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

#[test]
fn rewrite_z_on_a_session_is_node_for_node_the_output_of_abc() {
    let reports = check(
        &data_dir(),
        "rewrite_z",
        Compare::Isomorphic,
        &session(&["rewrite -z"]),
    )
    .unwrap();
    assert!(reports.len() >= 4, "{} rows", reports.len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

#[test]
fn script_rewrite_on_a_session_is_node_for_node_the_output_of_abc() {
    let g = groups()
        .iter()
        .find(|g| g.pass() == "script_rewrite")
        .unwrap();
    let reports = check(
        &data_dir(),
        &g.pass(),
        Compare::Isomorphic,
        &session(g.commands),
    )
    .unwrap();
    assert_eq!(reports.len(), g.inputs().len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

/// The whole command list runs in one session, without a commit between the commands, and gives
/// what the commands one after the other on an `IncAig` give.
#[test]
fn a_list_of_rewrites_in_one_session_is_the_list_on_an_incaig() {
    const LIST: &[&str] = &[
        "rewrite",
        "rewrite -z",
        "rewrite",
        "rewrite -z",
        "rewrite -z",
    ];
    let mut n = 0;
    for (name, aig) in rewrite_inputs() {
        let want = via_inc(&from_aig(&aig).unwrap(), LIST).unwrap();
        let (got, ir, m) = via_session_ir(&aig, LIST, Faults::default()).unwrap();
        committed_ir_is_valid(&ir, m).unwrap();
        assert!(isomorphic(&got, &want), "{name}");
        n += 1;
    }
    assert!(n >= 10, "{n} inputs");
}

// ---- the modules of the rest: XOR rows, two regions, roles ----

use std::collections::BTreeMap;

use craft_bit::aiger::module_to_aig;
use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, BitPortDir, Committed, Lit, NodeKind, Probes};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_kernel::run_at;
use craft_logic::dec::{self, DecShape};
use craft_logic::rwr::{RewriteParams, RewriteStats, rewrite_in};

use super::apply::Rng;
use super::body_strash::equal_by_miter;

const PLAIN: RewriteParams = RewriteParams {
    update_level: true,
    use_zeros: false,
};
const ZEROS: RewriteParams = RewriteParams {
    update_level: true,
    use_zeros: true,
};
const NO_LEVELS: RewriteParams = RewriteParams {
    update_level: false,
    use_zeros: false,
};

/// A random module: `inputs` inputs, `gates` gates over a window of earlier signals, a fifth of
/// them XOR rows, in blocks of 20 that belong to no region or to one of two regions. `outputs`
/// gates picked at random and the last four gates are outputs; the other gates that nothing reads
/// stay unread, as dead logic. With `roles`, the last gate of each of the first blocks of the two
/// regions holds a role.
pub(super) struct Net {
    pub(super) ir: BitIr,
    pub(super) m: BModuleId,
    pub(super) roles: usize,
}

pub(super) fn net(seed: u64, inputs: u32, gates: usize, outputs: usize, roles: bool) -> Net {
    net_in(BitIr::new(), seed, inputs, gates, outputs, roles)
}

/// [`net`] as module `m` of `ir`, after the modules it already has.
pub(super) fn net_in(
    mut ir: BitIr,
    seed: u64,
    inputs: u32,
    gates: usize,
    outputs: usize,
    roles: bool,
) -> Net {
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..inputs)
        .map(|i| ir.add_input(m, "i", i).unwrap())
        .collect();
    let mut rng = Rng(seed | 1);
    let mut sig = ins.clone();
    let mut held: [Vec<(Role, Lit)>; 2] = [Vec::new(), Vec::new()];
    for k in 0..gates {
        let lo = sig.len().saturating_sub(16);
        let pick = |rng: &mut Rng, sig: &[Lit]| {
            let l = sig[lo + rng.below(sig.len() - lo)];
            Lit::from_raw(l.raw() ^ rng.below(2) as u32)
        };
        let (a, b) = (pick(&mut rng, &sig), pick(&mut rng, &sig));
        let region = match (k / 20) % 3 {
            0 => None,
            r => Some(DpRegionId::new(r as u32 - 1)),
        };
        let g = if rng.below(5) == 0 {
            ir.xor(m, a, b, region).unwrap()
        } else {
            ir.and(m, a, b, region).unwrap()
        };
        sig.push(g);
        if roles
            && let Some(r) = region
            && k % 20 == 19
            && held[r.raw() as usize].len() < 3
        {
            let n = held[r.raw() as usize].len() as u32;
            held[r.raw() as usize].push((Role::Sum(n), g));
        }
    }
    for k in 0..outputs {
        let g = sig[ins.len() + rng.below(gates)];
        ir.add_output(m, "o", k as u32, g).unwrap();
    }
    // the last gates are read too, so most of the net is live
    for (k, g) in sig.iter().rev().take(4).enumerate() {
        ir.add_output(m, "t", k as u32, *g).unwrap();
    }
    let mut n = 0;
    for (r, ports) in held.into_iter().enumerate() {
        n += ports.len();
        ir.set_arith_ports(m, DpRegionId::new(r as u32), ports);
    }
    Net { ir, m, roles: n }
}

/// The roles of the module in order: region, role, literal.
pub(super) fn roles_of(ir: &BitIr, m: BModuleId) -> Vec<(u32, Role, Lit)> {
    ir.arith_regions()
        .filter(|(mm, ..)| *mm == m)
        .flat_map(|(_, r, ports)| ports.iter().map(move |(role, l)| (r.raw(), *role, *l)))
        .collect()
}

/// The network of the module with every role literal as one more output, through the AIGER
/// conversion: the reference of the tests does not go through `BitNet`.
pub(super) fn xag_with_roles(ir: &BitIr, m: BModuleId) -> IncAig {
    let mut copy = ir.clone();
    let n_out = copy
        .ports_of(m)
        .iter()
        .filter(|p| copy.port_info(**p).dir == BitPortDir::Out)
        .count() as u32;
    for (k, (_, _, l)) in roles_of(ir, m).into_iter().enumerate() {
        copy.add_output(m, "r", n_out + k as u32, l).unwrap();
    }
    from_aig(&module_to_aig(&copy, m).unwrap()).unwrap()
}

fn sim_rows(x: &IncAig) -> Vec<Vec<u64>> {
    let mut s = 0x9E37_79B9_7F4A_7C15_u64;
    let patterns: Vec<Vec<u64>> = (0..x.num_inputs())
        .map(|_| {
            (0..4)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    s
                })
                .collect()
        })
        .collect();
    x.simulate(&patterns)
}

/// The commands in one session on `ir`, then the commit.
fn run_session(
    ir: &mut BitIr,
    m: BModuleId,
    cmds: &[RewriteParams],
    faults: Faults,
) -> (Vec<RewriteStats>, Committed) {
    let (mut net, _) = BitNet::open_with(&mut *ir, m, &Serial, faults).unwrap();
    let stats = cmds.iter().map(|p| rewrite_in(&mut net, *p)).collect();
    let (_, done) = net.commit().unwrap();
    (stats, done)
}

/// The levels of the module from its output drivers and its roles, an XOR row counting as one
/// level. An error for a loop.
pub(super) fn depth_of(ir: &BitIr, m: BModuleId) -> Result<u32, String> {
    let mut roots: Vec<Lit> = ir
        .ports_of(m)
        .iter()
        .filter(|p| ir.port_info(**p).dir == BitPortDir::Out)
        .map(|p| Lit::from_raw(ir.port_info(*p).driver))
        .collect();
    roots.extend(roles_of(ir, m).into_iter().map(|(_, _, l)| l));
    let mut level: BTreeMap<u32, Option<u32>> = BTreeMap::new();
    let mut top = 0;
    for root in roots {
        let mut stack = vec![(root.node(), false)];
        while let Some((n, done)) = stack.pop() {
            let gate = matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
            if done {
                let f = ir.fanins(n);
                let l = 1 + f
                    .iter()
                    .map(|l| level[&l.node().raw()].unwrap_or(0))
                    .max()
                    .unwrap_or(0);
                level.insert(n.raw(), Some(l));
                continue;
            }
            match level.get(&n.raw()) {
                Some(Some(_)) => {}
                Some(None) => return Err("a loop".to_owned()),
                None if !gate => {
                    level.insert(n.raw(), Some(0));
                }
                None => {
                    level.insert(n.raw(), None);
                    stack.push((n, true));
                    for l in ir.fanins(n) {
                        stack.push((l.node(), false));
                    }
                }
            }
        }
        top = top.max(level[&root.node().raw()].unwrap_or(0));
    }
    Ok(top)
}

/// The committed IR passes `BitIr::verify` and its live rows have a post-order.
pub(super) fn committed_ir_is_valid(ir: &BitIr, m: BModuleId) -> Result<(), String> {
    let report = craft_bit::verify(ir, &craft_db::DpRegionTable::default().extended_to(4));
    if !report.is_ok() {
        return Err(format!("verify: {:?}", report.diags));
    }
    let nodes: Vec<_> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|n| ir.is_alive(*n))
        .collect();
    let index: BTreeMap<u32, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.raw(), i))
        .collect();
    let gate = |n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
    craft_bit::post_order(
        nodes.len(),
        |_| true,
        |i, k| {
            gate(nodes[i])
                .then(|| index.get(&ir.fanins(nodes[i])[k].node().raw()).copied())
                .flatten()
        },
    )
    .map_err(|l| format!("order: {l:?}"))?;
    Ok(())
}

/// The function, the order and the roles of `after` against `before`.
pub(super) fn kept(before: &BitIr, after: &BitIr, m: BModuleId) -> Result<(), String> {
    depth_of(after, m)?;
    committed_ir_is_valid(after, m)?;
    let (a, b) = (xag_with_roles(before, m), xag_with_roles(after, m));
    if sim_rows(&a) != sim_rows(&b) {
        return Err("simulation: the function changed".to_owned());
    }
    if !equal_by_miter(&a, &b) {
        return Err("miter: the function changed".to_owned());
    }
    Ok(())
}

// ---- I2 and I8: the function and the order are kept ----

/// One random module through three commands in one session: the function, the order and the
/// roles are kept. The rewrites, the roles and the live XOR rows of the run, or what broke.
fn random_case(seed: u64, faults: Faults) -> Result<(u32, usize, usize), String> {
    let n = net(seed * 6007, 6, 120, 6, seed.is_multiple_of(2));
    let mut ir = n.ir.clone();
    let (stats, done) = run_session(&mut ir, n.m, &[PLAIN, ZEROS, PLAIN], faults);
    kept(&n.ir, &ir, n.m)?;
    ensure(done.roles_dropped == 0, "a role is dropped")?;
    ensure(roles_of(&ir, n.m).len() == n.roles, "a role is lost")?;
    let xors = ir
        .nodes_of(n.m)
        .iter()
        .filter(|x| ir.is_alive(**x) && ir.node_kind(**x) == NodeKind::Xor)
        .count();
    Ok((stats.iter().map(|s| s.rewritten).sum(), n.roles, xors))
}

#[test]
fn random_modules_with_xor_rows_regions_and_roles_keep_their_function_and_have_no_loop() {
    let (mut rewritten, mut with_roles, mut xors) = (0, 0, 0);
    for seed in 1..=120_u64 {
        let (r, roles, x) =
            random_case(seed, Faults::default()).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        rewritten += r;
        with_roles += roles;
        xors += x;
    }
    assert!(
        rewritten > 100,
        "{rewritten} rewrites: the nets are too tame"
    );
    assert!(
        with_roles > 100 && xors > 100,
        "{with_roles} roles, {xors} XOR rows"
    );
}

// ---- I4 (b) and (d): a pinned root that is read moves its role, an unread one is no root ----

/// `top = ((a & b) & (a & c)) & d`: four ANDs on four leaves where three do (a gain of one). The
/// role `Sum(0)` of region 0 holds `top`; with `read`, an output reads it.
fn pinned_cone(read: bool) -> (BitIr, BModuleId, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = Some(DpRegionId::new(0));
    let g1 = ir.and(m, a, b, r).unwrap();
    let g2 = ir.and(m, a, c, r).unwrap();
    let g3 = ir.and(m, g1, g2, r).unwrap();
    let top = ir.and(m, g3, d, r).unwrap();
    let other = ir.and(m, d, e, None).unwrap();
    ir.add_output(m, "o", 0, other).unwrap();
    if read {
        ir.add_output(m, "p", 1, top).unwrap();
    }
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), top)]);
    (ir, m, top)
}

// ---- Abc_AigCleanup: unread logic is deleted first, with its cone ----

/// A module of AND gates only (so ABC is the reference node for node) and the same module with
/// dead logic: the first has `gates` gates over a window of earlier signals and a few outputs,
/// in the order of its AIGER form; the second adds `dead` more gates after it that nothing reads
/// and no role holds, so the live gates keep their order.
pub(super) fn dead_and_net(
    seed: u64,
    gates: usize,
    dead: usize,
) -> (BitIr, BModuleId, craft_aiger::Aig) {
    let mut base = BitIr::new();
    let m = base.add_module("m");
    let ins: Vec<Lit> = (0..6).map(|i| base.add_input(m, "i", i).unwrap()).collect();
    let mut rng = Rng(seed | 1);
    let mut sig = ins.clone();
    for _ in 0..gates {
        let lo = sig.len().saturating_sub(12);
        let mut pick = || {
            let l = sig[lo + rng.below(sig.len() - lo)];
            Lit::from_raw(l.raw() ^ rng.below(2) as u32)
        };
        let (a, b) = (pick(), pick());
        let g = base.and(m, a, b, None).unwrap();
        sig.push(g);
    }
    for k in 0..4 {
        let g = sig[ins.len() + rng.below(gates)];
        base.add_output(m, "o", k, g).unwrap();
    }
    // the clean module in the order of its AIGER form
    let clean = from_aig(&module_to_aig(&base, m).unwrap())
        .unwrap()
        .to_aig();
    let mut ir = BitIr::new();
    let (m, _) = craft_bit::aiger::aig_to_module(&clean, &mut ir, "m").unwrap();
    let mut sig: Vec<Lit> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|n| ir.is_alive(*n) && matches!(ir.node_kind(*n), NodeKind::Input | NodeKind::And))
        .map(|n| Lit::new(n, false))
        .collect();
    for _ in 0..dead {
        let lo = sig.len().saturating_sub(12);
        let mut pick = || {
            let l = sig[lo + rng.below(sig.len() - lo)];
            Lit::from_raw(l.raw() ^ rng.below(2) as u32)
        };
        let (a, b) = (pick(), pick());
        let g = ir.and(m, a, b, None).unwrap();
        sig.push(g);
    }
    (ir, m, clean)
}

/// The live gates that no gate, output or role reads.
pub(super) fn unread_unpinned(ir: &BitIr, m: BModuleId) -> usize {
    let mut read = std::collections::BTreeSet::new();
    let gates: Vec<_> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|n| ir.is_alive(*n) && matches!(ir.node_kind(*n), NodeKind::And | NodeKind::Xor))
        .collect();
    for g in &gates {
        read.extend(ir.fanins(*g).map(|l| l.node().raw()));
    }
    for p in ir.ports_of(m) {
        if ir.port_info(p).dir == BitPortDir::Out {
            read.insert(Lit::from_raw(ir.port_info(p).driver).node().raw());
        }
    }
    read.extend(roles_of(ir, m).into_iter().map(|(_, _, l)| l.node().raw()));
    gates.iter().filter(|g| !read.contains(&g.raw())).count()
}

/// The live gates of the module.
pub(super) fn live_gates(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .iter()
        .filter(|n| ir.is_alive(**n) && matches!(ir.node_kind(**n), NodeKind::And | NodeKind::Xor))
        .count()
}

/// The command on a module with dead logic: no unread gate is left and the result is what ABC
/// gives on the same graph with the dead logic dropped. Returns the unread gates before, and the
/// live gates before and after.
pub(super) fn dead_logic_case(
    seed: u64,
    gates: usize,
    cmd: &'static str,
) -> Result<(usize, usize, usize), String> {
    let (mut ir, m, clean) = dead_and_net(seed, gates, gates / 2);
    let dead = unread_unpinned(&ir, m);
    ensure(dead > 0, "the case has no dead logic")?;
    let want = via_inc(&from_aig(&clean).map_err(|e| e.0)?, &[cmd]).map_err(|e| e.0)?;
    let total = live_gates(&ir, m);
    {
        let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
        craft_logic::parity::run_in_session(&mut net, cmd).map_err(|e| e.0)?;
        net.commit().unwrap();
    }
    ensure(
        unread_unpinned(&ir, m) == 0,
        &format!("{cmd}: an unread gate is left"),
    )?;
    committed_ir_is_valid(&ir, m)?;
    let got = from_aig(&module_to_aig(&ir, m).map_err(|d| format!("{d:?}"))?).map_err(|e| e.0)?;
    ensure(
        isomorphic(&got, &want),
        &format!(
            "{cmd}: not the output of ABC {} vs {} ands, dead {dead}",
            got.num_gates(),
            want.num_gates()
        ),
    )?;
    Ok((dead, total, live_gates(&ir, m)))
}

#[test]
fn rewrite_deletes_unread_gates_first_and_matches_abc_on_the_live_graph() {
    let mut removed = 0;
    for (seed, cmd) in (1..=20_u64).flat_map(|s| ["rewrite", "rewrite -z"].map(|c| (s, c))) {
        let (dead, total, after) =
            dead_logic_case(seed, 150, cmd).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert!(
            total - after >= dead,
            "seed {seed} {cmd}: {total} to {after}, {dead} unread"
        );
        removed += total - after;
    }
    assert!(removed > 1000, "{removed} gates removed");
}

/// The role of a pinned root that is read follows the replacement.
fn read_root(f: Faults) -> Result<(), String> {
    let (mut ir, m, top) = pinned_cone(true);
    let before = ir.clone();
    let (stats, done) = run_session(&mut ir, m, &[PLAIN], f);
    ensure(stats[0].rewritten >= 1, "the cone is rewritten")?;
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    ensure(done.moved >= 1, "the role moves to the replacement")?;
    let ports = ir.arith_ports(m, DpRegionId::new(0)).to_vec();
    ensure(ports.len() == 1, "the role stays")?;
    ensure(ir.is_alive(ports[0].1.node()), "the role names a live row")?;
    ensure(ports[0].1 != top, "the role is on the new node")?;
    let ands = |ir: &BitIr| {
        ir.nodes_of(m)
            .iter()
            .filter(|n| ir.is_alive(**n) && ir.node_kind(**n) == NodeKind::And)
            .count()
    };
    ensure(
        ands(&ir) + 1 == ands(&before),
        "the replaced cone is freed and the new one has one gate less",
    )?;
    kept(&before, &ir, m)
}

/// An unread pinned node is no root: nothing is rewritten and the role stays where it is.
fn unread_root(f: Faults) -> Result<(), String> {
    let (mut ir, m, top) = pinned_cone(false);
    let before = ir.clone();
    // without levels: the unread node is above the largest level of the outputs, so the required
    // level of `-l` would refuse the replacement with or without the fault
    let (stats, done) = run_session(&mut ir, m, &[NO_LEVELS], f);
    ensure(
        stats.iter().all(|s| s.rewritten == 0),
        "an unread pinned node is not a root",
    )?;
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    ensure(
        ir.arith_ports(m, DpRegionId::new(0)) == [(Role::Sum(0), top)],
        "the role stays on its node",
    )?;
    kept(&before, &ir, m)
}

pub(super) fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

#[test]
fn a_pinned_root_that_is_read_moves_its_role() {
    read_root(Faults::default()).unwrap();
}

#[test]
fn the_fault_pins_not_moved_fails_the_freed_cone() {
    let f = Faults {
        pins_not_moved: true,
        ..Faults::default()
    };
    assert_eq!(
        read_root(f),
        Err("the replaced cone is freed and the new one has one gate less".to_owned())
    );
}

#[test]
fn an_unread_pinned_node_is_not_a_root_of_rewrite() {
    unread_root(Faults::default()).unwrap();
}

#[test]
fn the_fault_visit_unread_roots_fails_the_unread_root() {
    let f = Faults {
        visit_unread_roots: true,
        ..Faults::default()
    };
    assert_eq!(
        unread_root(f),
        Err("an unread pinned node is not a root".to_owned())
    );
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
            rewrite_in(&mut s, PLAIN);
            rewrite_in(&mut s, ZEROS);
            s.commit_with(&Serial).unwrap();
        } else {
            run_at(threads, || {
                let (mut s, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
                rewrite_in(&mut s, PLAIN);
                rewrite_in(&mut s, ZEROS);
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

// ---- I8: a graph that reads the root is refused ----

/// `a & b & c` as `(a & b) & c`: the first gate of the graph is the root of the case.
struct Chain;

impl DecShape for Chain {
    fn num_leaves(&self) -> usize {
        3
    }
    fn is_const(&self) -> bool {
        false
    }
    fn root(&self) -> (usize, bool) {
        (4, false)
    }
    fn num_and(&self) -> usize {
        2
    }
    fn and_edges(&self, k: usize) -> [(usize, bool); 2] {
        if k == 0 {
            [(0, false), (1, false)]
        } else {
            [(3, false), (2, false)]
        }
    }
}

/// `root = a & b` is read by the output. A graph whose first gate is `a & b` finds the root in the
/// table: a replacement of the root by that graph would make it read itself.
fn refusal(f: Faults) -> Result<(), String> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, _] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let root = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, root).unwrap();
    let (net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    let leaves = [net.input(0), net.input(1), net.input(2)];
    let mffc = craft_logic::window::MffcScratch::new();
    ensure(
        dec::count_new(&net, &mffc, root.node().raw(), &Chain, &leaves, 10, 100).is_none(),
        "a graph that reads the root is refused",
    )
}

#[test]
fn a_graph_that_reads_the_root_is_refused() {
    refusal(Faults::default()).unwrap();
}

#[test]
fn the_fault_root_not_refused_accepts_a_graph_that_reads_the_root() {
    let f = Faults {
        root_not_refused: true,
        ..Faults::default()
    };
    assert_eq!(
        refusal(f),
        Err("a graph that reads the root is refused".to_owned())
    );
}

/// End to end: `rewrite -z` of the named parity input `mult4` on the session is node for node what
/// the port on an `IncAig` gives. Under `root_not_refused` a zero-gain replacement of the root by
/// the graph that is the root is accepted, and the later nodes see another table and other cuts.
/// No seed of the random modules above shows the fault (3000 seeds with and without XOR rows,
/// regions and roles keep their function, order and roles, the replacement being a no-op), so
/// the case is a recorded input.
fn refusal_end_to_end(f: Faults) -> Result<(), String> {
    let (_, aig) = rewrite_inputs()
        .into_iter()
        .find(|(name, _)| name == "mult4")
        .unwrap();
    let want = via_inc(&from_aig(&aig).unwrap(), &["rewrite -z"]).unwrap();
    let got = via_session_with(&aig, &["rewrite -z"], f).map_err(|e| format!("{e:?}"))?;
    ensure(
        isomorphic(&got, &want),
        "rewrite -z on mult4 is not node for node the port of ABC",
    )
}

#[test]
fn a_session_with_the_root_refusal_gives_the_port_of_abc_end_to_end() {
    refusal_end_to_end(Faults::default()).unwrap();
}

#[test]
fn the_fault_root_not_refused_changes_rewrite_z_end_to_end() {
    let f = Faults {
        root_not_refused: true,
        ..Faults::default()
    };
    assert_eq!(
        refusal_end_to_end(f),
        Err("rewrite -z on mult4 is not node for node the port of ABC".to_owned())
    );
}

// ---- I9: `rewrite -l` never raises the depth ----

/// The first seed whose depth is larger after the run than before.
fn first_deeper(f: Faults, params: RewriteParams) -> Option<u64> {
    (1..=300_u64).find(|seed| {
        let n = net(seed * 6007, 6, 200, 6, false);
        let mut ir = n.ir.clone();
        run_session(&mut ir, n.m, &[params, params], f);
        depth_of(&ir, n.m).unwrap() > depth_of(&n.ir, n.m).unwrap()
    })
}

#[test]
fn rewrite_with_levels_never_raises_the_depth_through_xor_rows() {
    assert_eq!(first_deeper(Faults::default(), PLAIN), None);
    assert_eq!(first_deeper(Faults::default(), ZEROS), None);
}

#[test]
fn without_levels_the_depth_can_rise() {
    assert!(first_deeper(Faults::default(), NO_LEVELS).is_some());
}

#[test]
fn the_fault_xor_levels_stale_raises_the_depth() {
    let f = Faults {
        xor_levels_stale: true,
        ..Faults::default()
    };
    assert!(first_deeper(f, PLAIN).is_some());
}

// ---- I10 and I11: the cost follows the module ----

/// The rows the probes counted, the bytes of the session and of the cut sets for a rewrite of
/// module `m`, in an IR that holds a module `b` of `others` gates before it, so the global ids of
/// `m` depend on `others`.
fn work(others: usize) -> (u64, u64, u32, craft_bit::Bytes) {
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
    let st = rewrite_in(&mut s, PLAIN);
    let bytes: u64 = s.footprint().iter().map(|(_, b)| b.used).sum();
    s.commit().unwrap();
    (ir.probes().rows.get(), bytes, st.rewritten, st.cut_bytes)
}

#[test]
fn a_rewrite_of_one_module_visits_no_row_of_another_and_its_memory_follows_its_own_nodes() {
    let small = work(20);
    let big = work(4000);
    assert_eq!(small, big);
    let (rows, bytes, rewritten, cut_bytes) = small;
    assert!(
        rows > 0 && bytes > 0 && rewritten > 0 && cut_bytes.used > 0,
        "{rows} {bytes} {rewritten} {cut_bytes:?}"
    );
}

// ---- the parallel efficiency of open and commit ----

/// The CPU time in ns of every live thread of the process, by thread id (`schedstat` of
/// `/proc/self/task/*`).
fn task_ns() -> Vec<(String, u64)> {
    let mut v = Vec::new();
    if let Ok(d) = std::fs::read_dir("/proc/self/task") {
        for e in d.flatten() {
            let t = e.file_name().to_string_lossy().into_owned();
            let ns = std::fs::read_to_string(format!("/proc/self/task/{t}/schedstat"))
                .ok()
                .and_then(|s| s.split_whitespace().next()?.parse().ok());
            if let Some(ns) = ns {
                v.push((t, ns));
            }
        }
    }
    v
}

/// `SC_REWRITE_GATES` gates (default 100000), repeated `SC_REWRITE_REPS` times (default 200): the
/// parallel efficiency (CPU of all threads over wall time times threads) and the share of the
/// samples with exactly one thread busy, for the open and for the commit at 8 and 16 threads.
/// Run by hand in release: `cargo nextest run --release -p craft-logic --run-ignored only
/// --no-capture measure_session_efficiency`.
#[test]
#[ignore = "a measurement, run by hand"]
#[allow(
    clippy::disallowed_methods,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "a measurement: wall time, a sampler thread, numbers on stderr"
)]
fn measure_session_efficiency() {
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::time::{Duration, Instant};
    let env = |k: &str, d: usize| {
        std::env::var(k)
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(d)
    };
    let (gates, reps) = (
        env("SC_REWRITE_GATES", 100_000),
        env("SC_REWRITE_REPS", 200),
    );
    let aig = craft_aiger::read(&super::network_time::gen_aag(gates, 7), "gen").unwrap();
    let x = from_aig(&aig).unwrap();
    let mut base = BitIr::new();
    let (m, _) = craft_bit::aiger::aig_to_module(&x.to_aig(), &mut base, "m").unwrap();
    for threads in [8_usize, 16] {
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        let phase = AtomicU8::new(0);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let sampler_id = std::sync::OnceLock::<String>::new();
        // per phase (1 open, 2 commit): wall, cpu in ns, samples with one busy, samples busy
        let mut wall = [Duration::ZERO; 3];
        let mut cpu = [0_u64; 3];
        let hist = std::thread::scope(|sc| {
            let sampler = sc.spawn(|| {
                let me = std::fs::read_link("/proc/thread-self")
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_default();
                sampler_id.set(me.clone()).unwrap();
                let mut hist = [[0_u32; 2]; 3];
                let mut last = task_ns();
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_micros(500));
                    let now = task_ns();
                    let busy = now
                        .iter()
                        .filter(|(id, ns)| {
                            *id != me
                                && last
                                    .iter()
                                    .find(|(i, _)| i == id)
                                    .is_none_or(|(_, o)| ns > o)
                        })
                        .count();
                    let p = usize::from(phase.load(Ordering::Relaxed));
                    if p > 0 && busy > 0 {
                        hist[p][1] += 1;
                        if busy == 1 {
                            hist[p][0] += 1;
                        }
                    }
                    last = now;
                }
                hist
            });
            run_at(threads, || {
                while sampler_id.get().is_none() {
                    std::thread::yield_now();
                }
                let skip = sampler_id.get().unwrap().clone();
                let total = || -> u64 {
                    task_ns()
                        .iter()
                        .filter(|(id, _)| *id != skip)
                        .map(|(_, ns)| ns)
                        .sum()
                };
                for _ in 0..reps {
                    let mut ir = base.clone();
                    ir.unshare();
                    let (c0, t0) = (total(), Instant::now());
                    phase.store(1, Ordering::Relaxed);
                    let (s, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
                    phase.store(0, Ordering::Relaxed);
                    let (c1, t1) = (total(), Instant::now());
                    phase.store(2, Ordering::Relaxed);
                    s.commit_with(&KernelPar).unwrap();
                    phase.store(0, Ordering::Relaxed);
                    let (c2, t2) = (total(), Instant::now());
                    wall[1] += t1 - t0;
                    wall[2] += t2 - t1;
                    cpu[1] += c1 - c0;
                    cpu[2] += c2 - c1;
                }
            })
            .unwrap();
            stop.store(true, Ordering::Relaxed);
            sampler.join().unwrap()
        });
        for (p, name) in [(1, "open"), (2, "commit")] {
            let w = wall[p].as_secs_f64() / reps as f64;
            let c = cpu[p] as f64 / 1e9 / reps as f64;
            eprintln!(
                "gen:{gates} {name} at {threads} threads: wall {:.2} ms cpu {:.2} ms efficiency {:.2} one-thread share {:.2} ({} of {} samples) load {}",
                w * 1e3,
                c * 1e3,
                c / (w * threads as f64),
                f64::from(hist[p][0]) / f64::from(hist[p][1].max(1)),
                hist[p][0],
                hist[p][1],
                load.trim()
            );
        }
    }
}
