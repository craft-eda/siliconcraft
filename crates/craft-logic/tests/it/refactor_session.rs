//! `refactor` and `resub` on the session of a Bit IR module: the result is that of the `IncAig`
//! port node for node, the function of the module is kept, an unread pinned node is no root, a
//! divisor stays in the region of its root, and the result is the same at any thread count.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Committed, Lit, NodeKind};
use craft_core::id::DpRegionId;
use craft_kernel::run_at;
use craft_logic::Storage;
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::via_inc;
use craft_logic::parity::{Compare, Verdict, check, data_dir, via_session_ir, via_session_with};
use craft_logic::refactor::{RefactorParams, refactor_in};
use craft_logic::resub::{ResubParams, resub_in};
use craft_logic::script_cases::groups;
use craft_logic::{BitNet, Faults, KernelPar, NetError, isomorphic};

use super::rewrite_session::{
    committed_ir_is_valid, dead_logic_case, ensure, kept, net, roles_of, xag_with_roles,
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

// ---- I1b: parity on the session ----

fn parity_rows(pass: &str, cmds: &'static [&'static str]) {
    let reports = check(&data_dir(), pass, Compare::Isomorphic, &session(cmds))
        .unwrap_or_else(|e| panic!("{pass}: {e}"));
    assert!(reports.len() >= 4, "{pass}: {} rows", reports.len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{pass} {}", r.name);
        assert_eq!(r.ours, r.reference, "{pass} {}", r.name);
    }
}

#[test]
fn refactor_on_a_session_is_node_for_node_the_output_of_abc() {
    parity_rows("refactor", &["refactor"]);
}

#[test]
fn refactor_z_on_a_session_is_node_for_node_the_output_of_abc() {
    parity_rows("refactor_z", &["refactor -z"]);
}

#[test]
fn resub_on_a_session_is_node_for_node_the_output_of_abc() {
    parity_rows("resub_default", &["resub"]);
    parity_rows("resub_k6n2", &["resub -K 6 -N 2"]);
    parity_rows("resub_k6n2_z", &["resub -K 6 -N 2 -z"]);
    parity_rows("resub_k8n3", &["resub -K 8 -N 3"]);
}

#[test]
fn script_refactor_on_a_session_is_node_for_node_the_output_of_abc() {
    let g = groups()
        .iter()
        .find(|g| g.pass() == "script_refactor")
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
fn a_list_of_refactors_and_resubs_in_one_session_is_the_list_on_an_incaig() {
    const LIST: &[&str] = &[
        "refactor",
        "resub -K 6 -N 2",
        "refactor -z",
        "resub -K 6 -N 2",
        "refactor",
    ];
    let mut n = 0;
    for (name, aig) in craft_logic::fixtures::rewrite_inputs() {
        let want = via_inc(&from_aig(&aig).unwrap(), LIST).unwrap();
        let (got, ir, m) = via_session_ir(&aig, LIST, Faults::default()).unwrap();
        committed_ir_is_valid(&ir, m).unwrap();
        assert!(isomorphic(&got, &want), "{name}");
        n += 1;
    }
    assert!(n >= 10, "{n} inputs");
}

// ---- Abc_AigCleanup: unread logic is deleted first, with its cone ----

#[test]
fn refactor_and_resub_delete_unread_gates_first_and_match_abc_on_the_live_graph() {
    let mut removed = 0;
    for (seed, cmd) in
        (1..=20_u64).flat_map(|s| ["refactor", "refactor -z", "resub -K 6 -N 2"].map(|c| (s, c)))
    {
        let (dead, total, after) =
            dead_logic_case(seed, 150, cmd).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert!(
            total - after >= dead,
            "seed {seed} {cmd}: {total} to {after}, {dead} unread"
        );
        removed += total - after;
    }
    assert!(removed > 2000, "{removed} gates removed");
}

// ---- the commands on a session ----

#[derive(Copy, Clone)]
enum Cmd {
    Refactor(RefactorParams),
    Resub(ResubParams),
}

const RF: Cmd = Cmd::Refactor(RefactorParams {
    node_size_max: 10,
    min_saved: 1,
    update_level: true,
    use_zeros: false,
});
const RF_Z: Cmd = Cmd::Refactor(RefactorParams {
    node_size_max: 10,
    min_saved: 0,
    update_level: true,
    use_zeros: true,
});
const RS: Cmd = Cmd::Resub(ResubParams {
    cut_max: 6,
    steps_max: 2,
    min_saved: 1,
    update_level: true,
});
const RS_8: Cmd = Cmd::Resub(ResubParams {
    cut_max: 8,
    steps_max: 1,
    min_saved: 1,
    update_level: true,
});
/// Without levels: the unread node of the cases is above the largest level of the outputs.
const RF_FLAT: Cmd = Cmd::Refactor(RefactorParams {
    node_size_max: 10,
    min_saved: 1,
    update_level: false,
    use_zeros: false,
});
const RS_FLAT: Cmd = Cmd::Resub(ResubParams {
    cut_max: 8,
    steps_max: 1,
    min_saved: 1,
    update_level: false,
});

/// The count of replacements.
fn run_cmd<S: Storage>(net: &mut S, c: Cmd) -> u32 {
    match c {
        Cmd::Refactor(p) => refactor_in(net, p).unwrap().refactored,
        Cmd::Resub(p) => resub_in(net, p).unwrap().replaced,
    }
}

fn run_session(
    ir: &mut BitIr,
    m: BModuleId,
    cmds: &[Cmd],
    faults: Faults,
) -> (Vec<u32>, Committed) {
    let (mut net, _) = BitNet::open_with(&mut *ir, m, &Serial, faults).unwrap();
    let counts = cmds.iter().map(|c| run_cmd(&mut net, *c)).collect();
    let (_, done) = net.commit().unwrap();
    (counts, done)
}

// ---- I2 and I8: the function and the order are kept ----

fn random_case(seed: u64) -> Result<(u32, usize, usize, usize), String> {
    let n = net(seed * 6007, 6, 120, 6, seed.is_multiple_of(2));
    let mut ir = n.ir.clone();
    let (counts, done) = run_session(&mut ir, n.m, &[RF, RS, RF_Z, RS_8], Faults::default());
    kept(&n.ir, &ir, n.m)?;
    ensure(done.roles_dropped == 0, "a role is dropped")?;
    ensure(roles_of(&ir, n.m).len() == n.roles, "a role is lost")?;
    let xors = ir
        .nodes_of(n.m)
        .iter()
        .filter(|x| ir.is_alive(**x) && ir.node_kind(**x) == NodeKind::Xor)
        .count();
    // the gates the outputs and the roles read
    let live = |ir: &BitIr| xag_with_roles(ir, n.m).num_gates();
    // the replacements of the commands with a gain of at least one (`refactor -z` is left out:
    // a replacement of gain zero saves nothing)
    Ok((
        counts[0] + counts[1] + counts[3],
        n.roles,
        xors,
        (live(&n.ir).saturating_sub(live(&ir))) as usize,
    ))
}

#[test]
fn random_modules_with_xor_rows_regions_and_roles_keep_their_function_and_have_no_loop() {
    let (mut replaced, mut with_roles, mut xors, mut dropped) = (0, 0, 0, 0);
    for seed in 1..=120_u64 {
        let (r, roles, x, d) = random_case(seed).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        replaced += r;
        dropped += d;
        with_roles += roles;
        xors += x;
    }
    assert!(
        replaced > 50,
        "{replaced} replacements with a gain: the nets are too tame"
    );
    // the replacements are of live logic: the gates that the outputs and roles read went down
    assert!(
        dropped > 50,
        "{dropped} live gates saved: the nets are too tame"
    );
    assert!(
        with_roles > 100 && xors > 100,
        "{with_roles} roles, {xors} XOR rows"
    );
}

// ---- I4: pinned roots ----

/// `top = (a & b) & !(a & !b)` with the role `Sum(0)` of region 0: it is `a & b`, so the cone of
/// three gates has a gain of two in refactor and resub, and no node inside it has one. With
/// `read`, an output reads `top`.
fn pinned_top(read: bool) -> (BitIr, BModuleId, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, d, e] = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = Some(DpRegionId::new(0));
    let g1 = ir.and(m, a, b, r).unwrap();
    let n = ir.and(m, a, Lit::from_raw(b.raw() ^ 1), r).unwrap();
    let top = ir.and(m, g1, Lit::from_raw(n.raw() ^ 1), r).unwrap();
    let other = ir.and(m, d, e, None).unwrap();
    ir.add_output(m, "o", 0, other).unwrap();
    if read {
        ir.add_output(m, "p", 1, top).unwrap();
    }
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(craft_db::Role::Sum(0), top)]);
    (ir, m, top)
}

/// An unread pinned node is no root: nothing is replaced and the role stays where it is.
fn unread_root(cmd: Cmd, f: Faults) -> Result<(), String> {
    let (mut ir, m, top) = pinned_top(false);
    let before = ir.clone();
    let (counts, done) = run_session(&mut ir, m, &[cmd], f);
    ensure(counts[0] == 0, "an unread pinned node is not a root")?;
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    ensure(
        ir.arith_ports(m, DpRegionId::new(0)) == [(craft_db::Role::Sum(0), top)],
        "the role stays on its node",
    )?;
    ensure(ir.is_alive(top.node()), "the node of the role is alive")?;
    kept(&before, &ir, m)
}

/// The role of a pinned root that is read follows the replacement.
fn read_root(cmd: Cmd) -> Result<(), String> {
    let (mut ir, m, top) = pinned_top(true);
    let before = ir.clone();
    let (counts, done) = run_session(&mut ir, m, &[cmd], Faults::default());
    ensure(counts[0] >= 1, "the cone is replaced")?;
    ensure(done.roles_dropped == 0, "no role is dropped")?;
    let ports = ir.arith_ports(m, DpRegionId::new(0)).to_vec();
    ensure(ports.len() == 1, "the role stays")?;
    ensure(ir.is_alive(ports[0].1.node()), "the role names a live row")?;
    ensure(ports[0].1 != top, "the role is on the new node")?;
    kept(&before, &ir, m)
}

#[test]
fn an_unread_pinned_node_is_not_a_root_of_refactor_or_resub() {
    unread_root(RF_FLAT, Faults::default()).unwrap();
    unread_root(RS_FLAT, Faults::default()).unwrap();
}

#[test]
fn the_fault_visit_unread_roots_makes_refactor_and_resub_visit_the_unread_pinned_node() {
    let f = Faults {
        visit_unread_roots: true,
        ..Faults::default()
    };
    for cmd in [RF_FLAT, RS_FLAT] {
        assert_eq!(
            unread_root(cmd, f),
            Err("an unread pinned node is not a root".to_owned())
        );
    }
}

#[test]
fn the_fault_renumber_drops_pins_drops_the_role_of_an_unread_node_after_refactor_and_resub() {
    let f = Faults {
        renumber_drops_pins: true,
        ..Faults::default()
    };
    assert_eq!(
        unread_root(RF_FLAT, f),
        Err("the node of the role is alive".to_owned())
    );
    assert_eq!(
        unread_root(RS_FLAT, f),
        Err("the node of the role is alive".to_owned())
    );
}

#[test]
fn a_pinned_root_that_is_read_moves_its_role_in_refactor_and_resub() {
    read_root(RF_FLAT).unwrap();
    read_root(RS_FLAT).unwrap();
}

// ---- the region rule for divisors ----

/// Root `g1 = a & b` in region 0 (a tag of its own) and an equal `z = a & b` outside any region
/// (tag 0), both read by an output. `z_first` makes `z` before `g1`. The number of replacements,
/// the IR and its module.
fn divisor_case(z_first: bool, f: Faults) -> (u32, BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b] = [0, 1].map(|i| ir.add_input(m, "i", i).unwrap());
    let r = Some(DpRegionId::new(0));
    let (g1, z): (Lit, Lit);
    if z_first {
        z = ir.and(m, a, b, None).unwrap();
        g1 = ir.and(m, a, b, r).unwrap();
    } else {
        g1 = ir.and(m, a, b, r).unwrap();
        z = ir.and(m, a, b, None).unwrap();
    }
    assert_ne!(g1, z, "two rows");
    ir.add_output(m, "o", 0, g1).unwrap();
    ir.add_output(m, "p", 1, z).unwrap();
    let (counts, _) = run_session(&mut ir, m, &[RS_FLAT], f);
    (counts[0], ir, m)
}

fn and_count(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .iter()
        .filter(|x| ir.is_alive(**x) && ir.node_kind(**x) == NodeKind::And)
        .count()
}

#[test]
fn a_divisor_of_another_region_is_not_taken() {
    for z_first in [false, true] {
        let (n, ir, m) = divisor_case(z_first, Faults::default());
        assert_eq!(n, 0, "z_first {z_first}");
        assert_eq!(and_count(&ir, m), 2, "both gates stay");
    }
}

#[test]
fn the_fault_divisor_across_tags_takes_the_equal_gate_of_another_region() {
    let f = Faults {
        divisor_across_tags: true,
        ..Faults::default()
    };
    for z_first in [false, true] {
        let (n, ir, m) = divisor_case(z_first, f);
        assert_eq!(n, 1, "z_first {z_first}: the equal gate is taken");
        assert_eq!(and_count(&ir, m), 1, "one gate is left");
    }
}

// ---- I7: the same result at 1, 8 and 16 threads ----

#[test]
fn the_result_is_the_same_at_1_8_and_16_threads() {
    let n = net(77 * 6007, 12, 1000, 20, true);
    let run = |threads: usize| {
        let mut ir = n.ir.clone();
        ir.unshare();
        let m = n.m;
        let cmds = [RF, RS, RF_Z, RS_8];
        if threads == 1 {
            let (mut s, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
            for c in cmds {
                run_cmd(&mut s, c);
            }
            s.commit_with(&Serial).unwrap();
        } else {
            run_at(threads, || {
                let (mut s, _) = BitNet::open(&mut ir, m, &KernelPar).unwrap();
                for c in cmds {
                    run_cmd(&mut s, c);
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

// ---- parity: `refactor -z` on the recorded inputs ----

/// `refactor -z` of the recorded inputs on the session: the first whose result is not the port of
/// ABC. The refusal of a graph that reads the root (I8) has its fault cases in
/// `rewrite_session.rs`: under `root_not_refused`, `refactor -z` without levels does not end on
/// `mult6` (stopped after 600 s), and on 200 random modules it ends with no loop, so no refactor
/// case shows the fault in bounded time.
fn first_difference() -> Option<String> {
    for (name, aig) in craft_logic::fixtures::refactor_inputs() {
        let x = from_aig(&aig).unwrap();
        let want = via_inc(&x, &["refactor -z"]).unwrap();
        let Ok(got) = via_session_with(&aig, &["refactor -z"], Faults::default()) else {
            return Some(name);
        };
        if !isomorphic(&got, &want) {
            return Some(name);
        }
    }
    None
}

#[test]
fn refactor_z_on_the_recorded_inputs_is_node_for_node_the_port_of_abc() {
    assert_eq!(first_difference(), None);
}
