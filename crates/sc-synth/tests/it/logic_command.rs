//! One command of the logic optimisation script as a pass on the stored body (`LogicCommand`): the
//! chain of passes with a commit and a compaction after each command, the prune hook of the
//! compaction (the notes of the roles, the lost regions), the map as evidence of the check, the
//! roles that the commit drops (none) and the module-scoped prune. The reopen chain against one
//! session on the recorded rows is `craft-logic` `tests/it/reopen_parity.rs`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::assert_is_empty,
    clippy::verbose_bit_mask,
    reason = "tests; literals read best as a, b, m"
)]

use craft_bit::aiger::module_to_aig;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_db::{Db, DpRegionTable, Role};
use craft_kernel::Env;
use craft_logic::net::from_aig;
use craft_logic::recipe::script_in;
use craft_logic::{BitNet, Faults, KernelPar, isomorphic};
use sc_synth::arith::{
    lost_regions, lost_regions_in, prune_module, prune_unread_operands, prune_unread_operands_in,
    prune_unread_outputs, prune_unread_outputs_in,
};
use sc_synth::{
    BitSubject, HookSwitch, LogicCommand, ScriptCommand, ScriptReport, StepFaults, run_script,
    run_script_into, run_script_serial,
};

pub(crate) fn env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "logic_command".into();
    env.seed = 1;
    env
}

fn regions(n: u32) -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..n {
        t.add_dp_region(&format!("r{i}"));
    }
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

pub(crate) fn subject(ir: BitIr, n_regions: u32) -> BitSubject {
    BitSubject {
        ir,
        regions: regions(n_regions),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    }
}

/// A seeded module of `inputs` inputs and `gates` gates with equal gates and shared cones, so
/// that every command has something to change.
pub(crate) fn random_module(
    seed: u64,
    inputs: u32,
    gates: u32,
    outs: u32,
) -> (BitIr, BModuleId, Vec<Lit>) {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut pool: Vec<Lit> = (0..inputs)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    for _ in 0..gates {
        let pick = |n: u64, pool: &[Lit]| pool[(n % pool.len() as u64) as usize];
        let (mut a, mut b) = (pick(next(), &pool), pick(next(), &pool));
        if next() & 1 == 1 {
            a = a.not();
        }
        if next() & 3 == 0 {
            b = b.not();
        }
        if a.node() == b.node() {
            continue;
        }
        let g = if next() % 5 == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        pool.push(g);
    }
    for o in 0..outs {
        let l = pool[pool.len() - 1 - (o as usize % pool.len().min(8))];
        ir.add_output(m, &format!("o{o}"), 0, l).unwrap();
    }
    (ir, m, pool)
}

/// The module as an AIG in the node order of its stored rows, read as a network.
fn network(ir: &BitIr, m: BModuleId) -> craft_logic::inc::IncAig {
    from_aig(&module_to_aig(ir, m).unwrap()).unwrap()
}

#[test]
fn the_chain_of_passes_gives_the_network_of_one_session() {
    for seed in 1..=6u64 {
        let (ir, m, _) = random_module(seed, 10, 120, 6);
        let script = ScriptCommand::script(2, 3000).unwrap();
        // the chain: one pass for each command, a commit and a compaction after each
        let mut s = subject(ir.clone(), 0);
        let rep = run_script_serial(&mut env(), &mut s, &script, StepFaults::default()).unwrap();
        assert_eq!(rep.steps.len(), script.len());
        assert!(
            rep.steps.iter().all(|r| r.modules == 1),
            "one module in each step"
        );
        assert!(
            rep.steps.iter().map(|r| r.rows_dropped).sum::<u64>() > 0,
            "seed {seed}: the compactions drop rows"
        );
        // the one session of the reference mode
        let mut one = ir.clone();
        {
            let (mut net, _) = BitNet::open(&mut one, m, &KernelPar).unwrap();
            script_in(&mut net, 2, 3000, &craft_kernel::Job::default()).unwrap();
            net.commit().unwrap();
        }
        assert!(
            isomorphic(&network(&s.ir, m), &network(&one, m)),
            "seed {seed}: the chain is not the network of one session"
        );
    }
}

/// `s0 = a0 ^ b0` is read, `s1 = a1 ^ a0` with the operand gate `a1 = x & y` is not: both
/// were killed by an earlier step that did not take the roles out. Region 0 holds the roles
/// `A0`, `B0`, `A1`, `Sum0` and `Sum1`.
fn dead_operand_module() -> (BitIr, BModuleId, DpRegionId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a0, b0, x, y] = ["a0", "b0", "x", "y"].map(|n| ir.add_input(m, n, 0).unwrap());
    let r = DpRegionId::new(0);
    let a1 = ir.and(m, x, y, None).unwrap();
    let s0 = ir.xor(m, a0, b0, Some(r)).unwrap();
    let s1 = ir.xor(m, a1, a0, Some(r)).unwrap();
    ir.add_output(m, "o", 0, s0).unwrap();
    ir.set_arith_ports(
        m,
        r,
        vec![
            (Role::A(0), a0),
            (Role::B(0), b0),
            (Role::A(1), a1),
            (Role::Sum(0), s0),
            (Role::Sum(1), s1),
        ],
    );
    ir.kill_node(s1.node()).unwrap();
    ir.kill_node(a1.node()).unwrap();
    (ir, m, r)
}

fn codes(rep: &ScriptReport) -> Vec<&str> {
    rep.notes.iter().map(|d| d.code().as_str()).collect()
}

#[test]
fn the_hook_takes_out_the_dead_roles_and_the_pass_notes_them() {
    let (ir, m, r) = dead_operand_module();
    let mut s = subject(ir, 1);
    let rep = run_script(
        &mut env(),
        &mut s,
        &[ScriptCommand::Balance],
        StepFaults::default(),
    )
    .unwrap();
    assert_eq!(codes(&rep), ["SYN0918", "SYN0923"]);
    assert_eq!(
        rep.notes[0].message,
        format!("arithmetic region {r} lost the roles of 1 outputs that nothing reads")
    );
    assert_eq!(
        rep.notes[1].message,
        format!("arithmetic region {r} lost the roles of 1 operand bit that nothing reads")
    );
    assert!(rep.lost.is_empty(), "the region keeps its mark");
    let roles: Vec<Role> = s.ir.arith_ports(m, r).iter().map(|p| p.0).collect();
    assert_eq!(roles, [Role::A(0), Role::B(0), Role::Sum(0)]);
    assert!(rep.steps[0].rows_dropped >= 2, "the dead rows are gone");
}

/// Mutation: no hook, the commit refuses the operand role on a row that goes.
#[test]
fn without_the_hook_the_compaction_refuses_a_role_on_a_dead_row() {
    let (ir, ..) = dead_operand_module();
    let mut s = subject(ir.clone(), 1);
    let e = run_script(
        &mut env(),
        &mut s,
        &[ScriptCommand::Balance],
        StepFaults {
            no_hook: true,
            ..StepFaults::default()
        },
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0126");
    assert!(e.message.contains("role A(1) of region 0"), "{}", e.message);
    assert!(
        s.ir.content_eq(&ir),
        "a refused step leaves the Bit IR as it was"
    );
}

#[test]
fn a_region_that_lost_its_last_output_is_named_for_the_dissolve_and_keeps_no_role() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let r = DpRegionId::new(0);
    let g = ir.and(m, a, b, Some(r)).unwrap();
    let h = ir.xor(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    ir.set_arith_ports(m, r, vec![(Role::A(0), a), (Role::Sum(0), g)]);
    ir.kill_node(g.node()).unwrap();
    let mut s = subject(ir, 1);
    let rep = run_script(
        &mut env(),
        &mut s,
        &[ScriptCommand::Rewrite],
        StepFaults::default(),
    )
    .unwrap();
    assert_eq!(codes(&rep), ["SYN0918"]);
    assert_eq!(rep.lost, [r]);
    assert!(s.ir.arith_ports(m, r).is_empty());
}

/// The module has a dead gate before its second input, so the compaction moves that input.
fn moving_module() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let _dead = ir.and(m, a, b, None).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let g = ir.and(m, a, c, None).unwrap();
    let h = ir.xor(m, g, b, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    (ir, m)
}

#[test]
fn the_check_pairs_the_leaves_through_the_map() {
    let (ir, _) = moving_module();
    let mut s = subject(ir, 0);
    let rep = run_script(
        &mut env(),
        &mut s,
        &[ScriptCommand::Balance],
        StepFaults::default(),
    )
    .unwrap();
    assert!(rep.steps[0].rows_moved > 0, "an input got another id");
    assert!(rep.steps[0].rows_dropped > 0);
}

/// Mutation: the leaves are paired by their raw ids, which the compaction changed.
#[test]
fn pairing_the_leaves_by_id_fails_after_a_renumbering() {
    let (ir, _) = moving_module();
    let mut s = subject(ir.clone(), 0);
    let e = run_script(
        &mut env(),
        &mut s,
        &[ScriptCommand::Balance],
        HookSwitch::PairById.into(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0002");
    assert!(e.message.contains("input"), "{}", e.message);
    assert!(s.ir.content_eq(&ir));
}

/// No role is dropped at a commit while the session pins the nodes that hold roles: not on the
/// random modules and not on a module whose roles are on gates the commands rewrite.
#[test]
fn no_command_drops_a_role_at_its_commit() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..6)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    let r = DpRegionId::new(0);
    // a chain of equal and shared gates, the sum bits on some of them
    let g0 = ir.and(m, ins[0], ins[1], Some(r)).unwrap();
    let g1 = ir.and(m, g0, ins[2], Some(r)).unwrap();
    let g2 = ir.and(m, ins[0], ins[1], Some(r)).unwrap();
    let g3 = ir.and(m, g2, ins[3], Some(r)).unwrap();
    let g4 = ir.xor(m, g1, g3, Some(r)).unwrap();
    ir.add_output(m, "o", 0, g4).unwrap();
    ir.add_output(m, "p", 0, g1).unwrap();
    ir.set_arith_ports(
        m,
        r,
        vec![
            (Role::A(0), ins[0]),
            (Role::B(0), ins[1]),
            (Role::Sum(0), g1),
            (Role::Sum(1), g3),
            (Role::Sum(2), g4),
        ],
    );
    let mut s = subject(ir, 1);
    let rep = run_script(
        &mut env(),
        &mut s,
        &ScriptCommand::script(2, 3000).unwrap(),
        StepFaults::default(),
    )
    .unwrap();
    assert!(rep.steps.iter().all(|r| r.roles_dropped == 0));
    assert!(!codes(&rep).contains(&"SYN0924"), "{:?}", codes(&rep));
    assert!(rep.lost.is_empty());
    assert_eq!(s.ir.arith_ports(m, r).len(), 5, "every role is still there");
}

/// A random module whose every fifth gate holds a sum role of region 0.
pub(crate) fn with_roles(seed: u64) -> (BitIr, BModuleId) {
    let (mut ir, m, pool) = random_module(seed, 8, 150, 6);
    let roles: Vec<(Role, Lit)> = pool
        .iter()
        .skip(8)
        .step_by(5)
        .enumerate()
        .map(|(i, &l)| (Role::Sum(i as u32), l))
        .collect();
    ir.set_arith_ports(m, DpRegionId::new(0), roles);
    (ir, m)
}

/// No role is dropped at a commit: the whole script over modules with roles on random gates.
#[test]
fn no_role_is_dropped_by_a_whole_script_on_modules_with_roles() {
    for seed in 1..=12u64 {
        let (ir, m) = with_roles(seed);
        let roles = ir.arith_ports(m, DpRegionId::new(0)).len();
        let mut s = subject(ir, 1);
        let rep = run_script(
            &mut env(),
            &mut s,
            &ScriptCommand::script(2, 3000).unwrap(),
            StepFaults::default(),
        )
        .unwrap();
        assert_eq!(
            rep.steps.iter().map(|r| r.roles_dropped).sum::<u64>(),
            0,
            "seed {seed}"
        );
        assert!(!codes(&rep).contains(&"SYN0924"), "seed {seed}");
        assert_eq!(
            s.ir.arith_ports(m, DpRegionId::new(0)).len(),
            roles,
            "seed {seed}: every role is still there"
        );
    }
}

fn xor_rows(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| ir.is_alive(n) && matches!(ir.node_kind(n), craft_bit::NodeKind::Xor))
        .count()
}

/// The value of `l` when input number `k` has bit `k` of `pattern`.
fn value(ir: &BitIr, inputs: &[craft_bit::NodeId], l: Lit, pattern: u32) -> bool {
    let n = l.node();
    let v = match ir.node_kind(n) {
        craft_bit::NodeKind::Const0 => false,
        craft_bit::NodeKind::Input => {
            let k = inputs.iter().position(|&i| i == n).unwrap();
            pattern >> k & 1 == 1
        }
        kind => {
            let [a, b] = ir.fanins(n).map(|f| value(ir, inputs, f, pattern));
            if kind == craft_bit::NodeKind::Xor {
                a ^ b
            } else {
                a & b
            }
        }
    };
    v ^ l.is_compl()
}

/// The function of each role, one word of truth table bits over the 8 inputs.
fn role_functions(ir: &BitIr, m: BModuleId) -> Vec<Vec<bool>> {
    let inputs: Vec<_> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), craft_bit::NodeKind::Input))
        .collect();
    ir.arith_ports(m, DpRegionId::new(0))
        .iter()
        .map(|&(_, l)| (0..256).map(|p| value(ir, &inputs, l, p)).collect())
        .collect()
}

/// The whole-body script lists `expand_xor` first: the modules have XOR rows before, the passes
/// of the script see none, the function and the roles are kept, and each role is on a node that
/// computes what it computed (not only the count). Mutation: the commands alone leave XOR rows,
/// so the first assertion tells the two apart.
#[test]
fn the_script_after_expand_xor_runs_on_the_expanded_form_and_keeps_function_and_roles() {
    for seed in 1..=6u64 {
        let (ir, m) = with_roles(seed);
        let before = xor_rows(&ir, m);
        assert!(before > 0, "seed {seed}: the module has XOR rows");
        let want = role_functions(&ir, m);
        let cmds = ScriptCommand::script(2, 3000).unwrap();
        let mut alone = subject(ir.clone(), 1);
        run_script(
            &mut env_unchecked(),
            &mut alone,
            &cmds,
            StepFaults::default(),
        )
        .unwrap();
        assert!(
            xor_rows(&alone.ir, m) > 0,
            "seed {seed}: the commands alone keep XOR rows"
        );
        let mut s = subject(ir.clone(), 1);
        let mut pass = sc_synth::ExpandXor::default();
        craft_pass::run_pass_at(
            &mut env_unchecked(),
            0,
            &mut pass,
            &mut s,
            &sc_synth::rewrite::RewriteRefinement,
        )
        .unwrap();
        assert!(pass.report.expanded > 0 && pass.report.roles_dropped == 0);
        assert_eq!(
            xor_rows(&s.ir, m),
            0,
            "seed {seed}: no XOR row after the pass"
        );
        assert_eq!(
            role_functions(&s.ir, m),
            want,
            "seed {seed}: roles after the pass"
        );
        let rep = run_script(&mut env_unchecked(), &mut s, &cmds, StepFaults::default()).unwrap();
        assert_eq!(xor_rows(&s.ir, m), 0, "seed {seed}: no XOR row is left");
        assert_eq!(rep.steps.iter().map(|r| r.roles_dropped).sum::<u64>(), 0);
        assert_eq!(
            role_functions(&s.ir, m),
            want,
            "seed {seed}: roles after the script"
        );
        crate::logic_command_time::case_checks::bit_same_function(&ir, &s.ir, false).unwrap();
    }
}

/// `expand_xor` has no prune hook: every region that its run leaves without what makes it an
/// adder is named in its report (`report.lost`), so the stage dissolves it at its end; a region
/// that the pass keeps whole is not named. The roles move to the images of their XOR rows, so no
/// commit drops one here and the report names none; a pass that dropped a role and did not say
/// so leaves a region for `lost_regions_in` to find that the report does not hold. Mutation:
/// without `report.lost.extend(lost_regions_in(..))` and with a dropped role the second
/// assertion fails.
#[test]
fn expand_xor_names_every_region_it_leaves_lost() {
    for seed in 1..=6u64 {
        let (ir, m) = with_roles(seed);
        let mut s = subject(ir, 1);
        let mut pass = sc_synth::ExpandXor::default();
        craft_pass::run_pass_at(
            &mut env_unchecked(),
            0,
            &mut pass,
            &mut s,
            &sc_synth::rewrite::RewriteRefinement,
        )
        .unwrap();
        assert!(pass.report.expanded > 0, "seed {seed}: the pass edits");
        assert_eq!(pass.report.roles_dropped, 0, "seed {seed}");
        assert!(
            lost_regions_in(&s.ir, m)
                .iter()
                .all(|r| pass.report.lost.contains(r)),
            "seed {seed}: a lost region is not in the report"
        );
        assert!(
            pass.report.lost.is_empty(),
            "seed {seed}: a whole region is named"
        );
    }
}

/// The note of the roles that a commit drops: its code, the command and module it names, the
/// count; none for 0. Mutation: the fault that leaves it out fails the second half.
#[test]
fn the_roles_a_commit_drops_have_a_note() {
    let step = LogicCommand::new(ScriptCommand::RewriteZ);
    assert!(step.dropped_note("top", 0).is_none());
    let one = step.dropped_note("top", 1).unwrap();
    assert_eq!(one.code().as_str(), "SYN0924");
    assert_eq!(
        one.message,
        "the command `rewrite -z` dropped 1 role of arithmetic regions in module `top` at its commit"
    );
    let two = step.dropped_note("top", 2).unwrap();
    assert!(two.message.contains("dropped 2 roles"), "{}", two.message);
    let mut quiet = LogicCommand::new(ScriptCommand::RewriteZ);
    quiet.faults.silent_roles_dropped = true;
    assert!(quiet.dropped_note("top", 2).is_none());
}

/// Two modules: the module-scoped forms read the regions of their module only and give the
/// answer of the whole-design forms restricted to it.
#[test]
fn the_module_scoped_prune_reads_its_module_only() {
    let build = || {
        let mut ir = BitIr::new();
        let mut ms = Vec::new();
        for (name, r) in [("p", 0), ("q", 1)] {
            let m = ir.add_module(name);
            let a = ir.add_input(m, "a", 0).unwrap();
            let b = ir.add_input(m, "b", 0).unwrap();
            let r = DpRegionId::new(r);
            let g = ir.and(m, a, b, Some(r)).unwrap();
            let h = ir.xor(m, a, b, Some(r)).unwrap();
            ir.add_output(m, "o", 0, g).unwrap();
            ir.set_arith_ports(
                m,
                r,
                vec![(Role::A(0), a), (Role::Sum(0), g), (Role::Sum(1), h)],
            );
            ir.kill_node(h.node()).unwrap();
            ms.push(m);
        }
        (ir, ms)
    };
    let (mut ir, ms) = build();
    let (p, q) = (ms[0], ms[1]);
    let out = prune_unread_outputs_in(&mut ir, q);
    assert_eq!(out, vec![(DpRegionId::new(1), 1, false)]);
    assert_eq!(
        ir.arith_ports(p, DpRegionId::new(0)).len(),
        3,
        "the other module is untouched"
    );
    assert_eq!(ir.arith_ports(q, DpRegionId::new(1)).len(), 2);
    assert!(prune_unread_operands_in(&mut ir, q).is_empty());
    assert!(lost_regions_in(&ir, q).is_empty());
    // the whole-design forms are the module forms in module order
    let (mut whole, _) = build();
    let (mut each, ms) = build();
    let all = prune_unread_outputs(&mut whole);
    let mut per: Vec<_> = Vec::new();
    for &m in &ms {
        per.extend(prune_unread_outputs_in(&mut each, m));
    }
    assert_eq!(all, per);
    assert_eq!(prune_unread_operands(&mut whole), vec![]);
    assert!(lost_regions(&whole).is_empty());
    // the hook form returns the lost regions and takes their roles out
    let (mut ir, ms) = build();
    let a = ir.arith_ports(ms[0], DpRegionId::new(0))[0].1;
    ir.set_arith_ports(ms[0], DpRegionId::new(0), vec![(Role::A(0), a)]);
    let pm = prune_module(&mut ir, ms[0]);
    assert_eq!(pm.lost, vec![DpRegionId::new(0)]);
    assert!(ir.arith_ports(ms[0], DpRegionId::new(0)).is_empty());
}

/// The faults of the session that make the commit drop roles. The test reads which of them do.
fn session_faults() -> [(&'static str, StepFaults); 2] {
    let with = |session: Faults| StepFaults {
        session,
        ..StepFaults::default()
    };
    [
        (
            "rebuild_roles_not_moved",
            with(Faults {
                rebuild_roles_not_moved: true,
                ..Faults::default()
            }),
        ),
        (
            "rebuild_pins_not_roots",
            with(Faults {
                rebuild_pins_not_roots: true,
                ..Faults::default()
            }),
        ),
    ]
}

/// The self-check is off for a run with a session fault: the fault breaks the roles, not the
/// function, and the point is the note.
fn env_unchecked() -> Env {
    let mut e = env();
    e.knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(false),
    );
    e
}

fn drops_over_seeds(faults: StepFaults) -> (u64, Vec<String>) {
    let (mut dropped, mut notes) = (0, Vec::new());
    let mut failed: Vec<(u64, String)> = Vec::new();
    for seed in 1..=12u64 {
        let (ir, _) = with_roles(seed);
        let mut s = subject(ir, 1);
        let script = ScriptCommand::script(2, 3000).unwrap();
        // The serial script: `dc2` is the rebuild of the whole session there (by units it is no
        // rebuild, so the faults of the rebuild do not reach the commit).
        let rep = match run_script_serial(&mut env_unchecked(), &mut s, &script, faults) {
            Ok(rep) => rep,
            Err(e) => {
                // a failing seed is collected and the test fails on it below
                failed.push((seed, e.code().as_str().to_owned()));
                continue;
            }
        };
        dropped += rep.steps.iter().map(|r| r.roles_dropped).sum::<u64>();
        notes.extend(
            rep.notes
                .iter()
                .filter(|d| d.code().as_str() == "SYN0924")
                .map(|d| d.message.clone()),
        );
    }
    assert!(failed.is_empty(), "a seed failed the script: {failed:?}");
    (dropped, notes)
}

/// A fault of the session makes the commit drop roles, and the pass notes them with `SYN0924`
/// in `StepReport::notes`. Mutations: `silent_roles_dropped` leaves the note out, and so does
/// taking `r.notes.extend(dropped)` out of the pass; both fail the assertion on the note.
#[test]
fn roles_that_the_commit_drops_are_noted_by_the_pass() {
    let mut found = Vec::new();
    for (name, faults) in session_faults() {
        let (dropped, notes) = drops_over_seeds(faults);
        found.push((name, dropped, notes.len()));
        if dropped > 0 {
            assert!(!notes.is_empty(), "{name}: dropped {dropped} and no note");
            assert!(
                notes
                    .iter()
                    .all(|m| m.contains("module `top`") && m.contains("at its commit")),
                "{notes:?}"
            );
            let quiet = StepFaults {
                silent_roles_dropped: true,
                ..faults
            };
            let (again, none) = drops_over_seeds(quiet);
            assert_eq!(again, dropped, "{name}: the same roles are dropped");
            assert_eq!(none.len(), 0, "{name}: and none is noted");
        }
    }
    assert!(
        found
            .iter()
            .any(|&(_, dropped, notes)| dropped > 0 && notes > 0),
        "no session fault makes the commit drop a role: {found:?}"
    );
}

/// A sweep that stops with pairs pending and none ready is `SYN0927` (its own code: `SYN0925` is
/// a port that refuses its options). The fault `par_sweep_never_ready` takes no pair as ready.
#[test]
fn a_sweep_with_pairs_pending_and_none_ready_is_syn0927() {
    use craft_pass::Pass;
    let (ir, _, _) = random_module(1, 10, 160, 6);
    let mut s = subject(ir, 0);
    let mut pass = LogicCommand::new(ScriptCommand::Fraig { conflicts: 1000 });
    pass.faults = StepFaults {
        session: craft_logic::Faults {
            par_sweep_never_ready: true,
            ..craft_logic::Faults::default()
        },
        ..StepFaults::default()
    };
    let e = pass.run(&mut s, &mut env()).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0927");
    assert!(
        e.message
            .starts_with("the command `&get -n; &fraig` stopped on module `top`: the sweep has"),
        "{}",
        e.message
    );
}

/// A port that refuses its options is `SYN0925` with the command, the module and the cause, and
/// the commands before it are in the report that `run_script_into` keeps.
#[test]
fn a_command_that_the_port_refuses_is_syn0925_and_the_earlier_commands_are_kept() {
    let (ir, _) = moving_module();
    let mut s = subject(ir.clone(), 0);
    let mut rep = ScriptReport::default();
    let e = run_script_into(
        &mut env(),
        &mut s,
        &[ScriptCommand::Balance, ScriptCommand::Resub],
        StepFaults {
            bad_resub: true,
            ..StepFaults::default()
        },
        &mut rep,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0925");
    assert!(
        e.message
            .starts_with("the command `resub -K 3 -N 2` failed on module `m`: resub: K is 4"),
        "{}",
        e.message
    );
    assert_eq!(rep.steps.len(), 1, "the balance before it is kept");
    assert!(rep.steps[0].rows_dropped > 0);
    // the balance was committed: the subject is the result of the balance only
    let mut only = subject(ir, 0);
    run_script(
        &mut env(),
        &mut only,
        &[ScriptCommand::Balance],
        StepFaults::default(),
    )
    .unwrap();
    assert!(s.ir.content_eq(&only.ir));
}

/// A cancelled job is not wrapped: its own code comes through.
#[test]
fn a_cancelled_job_keeps_its_own_code() {
    let (ir, _) = moving_module();
    let mut s = subject(ir, 0);
    let mut e = env();
    e.job.cancel();
    let d = run_script(
        &mut e,
        &mut s,
        &[ScriptCommand::Balance],
        StepFaults::default(),
    )
    .unwrap_err();
    assert!(
        d.code().as_str().starts_with("KRN"),
        "{}",
        d.code().as_str()
    );
}

/// The names of the commands are matched exactly and a missing or zero budget is refused.
#[test]
fn the_commands_of_a_script_are_matched_exactly() {
    assert!(ScriptCommand::from_text("balance").is_ok());
    assert!(ScriptCommand::from_text("&dc2").is_ok());
    let e = ScriptCommand::from_text("rewrite -zz").unwrap_err();
    assert!(e.contains("`rewrite -zz` is no command"), "{e}");
    let e = ScriptCommand::parse("rewritez", None).unwrap_err();
    assert!(e.contains("`rewritez` is no command"), "{e}");
    assert!(e.contains("balance, rewrite, rewrite_z"), "{e}");
    assert!(
        ScriptCommand::parse("fraig", None)
            .unwrap_err()
            .contains("needs the option `conflicts`")
    );
    assert!(
        ScriptCommand::parse("fraig", Some(0))
            .unwrap_err()
            .contains("at least 1")
    );
    assert_eq!(
        ScriptCommand::parse("fraig", Some(7)).unwrap(),
        ScriptCommand::Fraig { conflicts: 7 }
    );
    assert!(ScriptCommand::script(2, 0).is_err());
    assert_eq!(ScriptCommand::script(1, 0).unwrap().len(), 11);
    assert_eq!(ScriptCommand::script(2, 5).unwrap().len(), 13);
}

/// Mutation: the pass does not hand its map to the check. A module with no map is a mismatch,
/// never a pairing by raw id.
#[test]
fn a_module_with_no_map_is_a_mismatch() {
    let (ir, _) = moving_module();
    let mut s = subject(ir.clone(), 0);
    let e = run_script(
        &mut env(),
        &mut s,
        &[ScriptCommand::Balance],
        StepFaults {
            map_not_kept: true,
            ..StepFaults::default()
        },
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0002");
    assert!(e.message.contains("node map"), "{}", e.message);
    let mut ok = subject(ir, 0);
    run_script(
        &mut env(),
        &mut ok,
        &[ScriptCommand::Balance],
        StepFaults::default(),
    )
    .unwrap();
}

/// The result is the same IR text at 1, 8 and 16 threads, on modules with roles.
#[test]
fn the_result_is_the_same_text_at_any_thread_count() {
    let text = |threads: usize, seed: u64| {
        let (ir, _) = with_roles(seed);
        let mut s = subject(ir, 1);
        let script = ScriptCommand::script(2, 3000).unwrap();
        craft_kernel::run_at(threads, || {
            run_script(&mut env(), &mut s, &script, StepFaults::default()).unwrap();
        })
        .unwrap();
        craft_bit::text::print(&s.ir, &Db::new().snapshot().design)
    };
    for seed in [3u64, 5, 8] {
        let one = text(1, seed);
        assert!(one.contains("module"), "{one}");
        for t in [8, 16] {
            assert_eq!(text(t, seed), one, "seed {seed}, {t} threads");
        }
    }
}

// ---- frozen nodes: the guards on the whole body that replace the exclusions of the jobs ----

pub(crate) fn live_gates(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .iter()
        .filter(|n| {
            ir.is_alive(**n)
                && matches!(
                    ir.node_kind(**n),
                    craft_bit::NodeKind::And | craft_bit::NodeKind::Xor
                )
        })
        .count()
}

/// Runs one command on the module, with the faults and the library of the multiplexer shapes.
pub(crate) fn run_one(
    ir: BitIr,
    command: ScriptCommand,
    faults: StepFaults,
    keep_mux: Option<std::sync::Arc<sc_synth::MatchLib>>,
) -> BitSubject {
    use craft_pass::Pass;
    let mut s = subject(ir, 1);
    let mut pass = LogicCommand::new(command);
    pass.faults = faults;
    if let Some(lib) = keep_mux {
        pass = pass.with_keep_mux(lib);
    }
    pass.run(&mut s, &mut env()).unwrap();
    s
}

/// `y = (x & z) & (x & c)`, `x = a & b`, `z = c & d`, every gate in region 0, which has the role
/// `role` on `y`: five gates, three after `refactor`.
fn redundant_region(role: Role) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let r = Some(DpRegionId::new(0));
    let ins: Vec<Lit> = (0..4).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let x = ir.and(m, ins[0], ins[1], r).unwrap();
    let z = ir.and(m, ins[2], ins[3], r).unwrap();
    let u = ir.and(m, x, ins[2], r).unwrap();
    let v = ir.and(m, x, z, r).unwrap();
    let y = ir.and(m, v, u, r).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(role, y)]);
    (ir, m)
}

#[test]
fn the_gates_of_an_array_read_are_frozen_for_every_command() {
    let (ir, m) = redundant_region(Role::RData(0));
    let s = run_one(
        ir.clone(),
        ScriptCommand::Refactor,
        StepFaults::default(),
        None,
    );
    assert_eq!(live_gates(&s.ir, m), 5, "the array read is not optimised");
    // the same gates unfrozen are optimised (the fault turns the guards off)
    let faults = StepFaults {
        thaw: true,
        ..StepFaults::default()
    };
    let s = run_one(ir, ScriptCommand::Refactor, faults, None);
    assert_eq!(
        live_gates(&s.ir, m),
        3,
        "without the guard the region is optimised"
    );
}

/// A marked adder is not on the deepest path of the body, so the level rule of `refactor` (the
/// largest level of the body, as in ABC) would give it the slack of the body: the region is left
/// alone by every command, `refactor` included.
#[test]
fn the_gates_of_an_arithmetic_region_are_frozen_for_refactor_too() {
    let (ir, m) = redundant_region(Role::Sum(0));
    let s = run_one(
        ir.clone(),
        ScriptCommand::Refactor,
        StepFaults::default(),
        None,
    );
    assert_eq!(
        live_gates(&s.ir, m),
        5,
        "marked arithmetic is not optimised by refactor"
    );
    let faults = StepFaults {
        thaw: true,
        ..StepFaults::default()
    };
    let s = run_one(ir, ScriptCommand::Refactor, faults, None);
    assert_eq!(live_gates(&s.ir, m), 3, "without the guard it is optimised");
}

/// `p = (a & b) & c` and `q = a & (b & c)`, equal, four gates in region 0 with the role `Sum(0)`
/// on `p`.
fn equal_pair_region() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let r = Some(DpRegionId::new(0));
    let ins: Vec<Lit> = (0..3).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let ab = ir.and(m, ins[0], ins[1], r).unwrap();
    let p = ir.and(m, ab, ins[2], r).unwrap();
    let bc = ir.and(m, ins[1], ins[2], r).unwrap();
    let q = ir.and(m, ins[0], bc, r).unwrap();
    ir.add_output(m, "p", 0, p).unwrap();
    ir.add_output(m, "q", 1, q).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), p)]);
    (ir, m)
}

#[test]
fn the_gates_of_an_arithmetic_region_are_frozen_for_the_sweep_too() {
    let (ir, m) = equal_pair_region();
    let sweep = ScriptCommand::Fraig { conflicts: 1000 };
    let s = run_one(ir.clone(), sweep, StepFaults::default(), None);
    assert_eq!(
        live_gates(&s.ir, m),
        4,
        "the sweep leaves the marked region"
    );
    let faults = StepFaults {
        thaw: true,
        ..StepFaults::default()
    };
    let s = run_one(ir, sweep, faults, None);
    assert_eq!(
        live_gates(&s.ir, m),
        2,
        "without the guard the sweep merges the pair"
    );
}

/// `dc2` by units leaves the gates of an arithmetic region out of every unit (a frozen gate is a
/// boundary); the fault `thaw` puts them in, and the equal pair is merged.
#[test]
fn a_dc2_unit_holds_no_gate_of_an_arithmetic_region() {
    let (ir, m) = equal_pair_region();
    let s = run_one(ir.clone(), ScriptCommand::Dc2, StepFaults::default(), None);
    assert_eq!(live_gates(&s.ir, m), 4, "dc2 leaves the marked region");
    let faults = StepFaults {
        thaw: true,
        ..StepFaults::default()
    };
    let s = run_one(ir, ScriptCommand::Dc2, faults, None);
    assert!(
        live_gates(&s.ir, m) < 4,
        "without the guard a unit holds the region and dc2 merges the pair"
    );
}

/// `F = a & b` is a gate of region 0 that holds the role `Sum(0)`, so it is frozen; `g = !F & c`
/// and `o = F & !g` (which is `F`) are untagged, `o` is read by a port. `dc2` turns `o` into `F`
/// only if a frozen node may take over: it may not (`dec::may_take_over`), so the three gates stay.
#[test]
fn dc2_does_not_let_a_frozen_gate_take_over_a_unit_output() {
    let build = || {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let r = Some(DpRegionId::new(0));
        let ins: Vec<Lit> = (0..3).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
        let f = ir.and(m, ins[0], ins[1], r).unwrap();
        let g = ir.and(m, f.not(), ins[2], None).unwrap();
        let o = ir.and(m, f, g.not(), None).unwrap();
        ir.add_output(m, "o", 0, o).unwrap();
        ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), f)]);
        (ir, m)
    };
    let (ir, m) = build();
    let s = run_one(ir, ScriptCommand::Dc2, StepFaults::default(), None);
    assert_eq!(
        live_gates(&s.ir, m),
        3,
        "the frozen gate takes nothing over"
    );
    let (ir, m) = build();
    let faults = StepFaults {
        session: craft_logic::Faults {
            dc2_ignores_take_over: true,
            ..craft_logic::Faults::default()
        },
        ..StepFaults::default()
    };
    let s = run_one(ir, ScriptCommand::Dc2, faults, None);
    assert!(
        live_gates(&s.ir, m) < 3,
        "without the check `o` becomes the frozen gate"
    );
}

/// A gate that only a role holds (no reader) is not replaced: `Edit::replace` leaves a node
/// without readers alone, so the cone stays with its role, on purpose.
#[test]
fn dc2_keeps_the_cone_of_a_gate_that_only_a_role_holds() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins: Vec<Lit> = (0..3).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let x = ir.and(m, ins[0], ins[1], None).unwrap();
    let y = ir.and(m, ins[0], ins[2], None).unwrap();
    let z = ir.and(m, x, y, None).unwrap();
    ir.add_output(m, "o", 0, ins[0]).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), z)]);
    let s = run_one(ir, ScriptCommand::Dc2, StepFaults::default(), None);
    assert_eq!(live_gates(&s.ir, m), 3, "the cone of the pinned gate stays");
}

#[test]
fn a_four_way_multiplexer_shape_is_frozen_when_keep_mux_gives_the_library() {
    let lib = std::sync::Arc::new(crate::common::fixture::match_lib().clone());
    let (ir, m, _, _) = mux4_design();
    let text = |ir: &BitIr| format!("{:?}", module_to_aig(ir, m).unwrap());
    let before = text(&ir);
    let kept = run_one(
        ir.clone(),
        ScriptCommand::Balance,
        StepFaults::default(),
        Some(lib),
    );
    let free = run_one(ir, ScriptCommand::Balance, StepFaults::default(), None);
    assert_eq!(text(&kept.ir), before, "the shape is kept");
    assert_ne!(
        text(&free.ir),
        before,
        "the same shape is rebuilt without the library"
    );
}

// ---- the parallel sweep as the command `fraig` ----

fn text_of(s: &BitSubject) -> String {
    craft_bit::text::print(&s.ir, &Db::new().snapshot().design)
}

fn sweep_with(ir: BitIr, serial: bool, faults: StepFaults) -> (BitSubject, sc_synth::StepReport) {
    sweep_at(ir, 100_000, serial, faults)
}

fn sweep_at(
    ir: BitIr,
    conflicts: u64,
    serial: bool,
    faults: StepFaults,
) -> (BitSubject, sc_synth::StepReport) {
    use craft_pass::Pass;
    let command = ScriptCommand::Fraig { conflicts };
    let mut s = subject(ir, 0);
    let mut pass = if serial {
        LogicCommand::serial(command)
    } else {
        LogicCommand::new(command)
    };
    pass.faults = faults;
    pass.run(&mut s, &mut env()).unwrap();
    (s, pass.report)
}

/// Every call is decided (a budget of 100000 conflicts on small modules), so the command gives the
/// network of the serial sweep: the same merges, the same text, not only the same function. The
/// function is checked on the rows of the input as well (`self_check` is on in `env()`, and the
/// network is compared to the input).
#[test]
fn the_command_gives_the_network_of_the_serial_sweep_where_every_call_is_decided() {
    let mut merged = 0;
    for seed in 1..=12u64 {
        let (ir, m, _) = random_module(seed, 10, 160, 6);
        let before = live_gates(&ir, m);
        let (par, _) = sweep_with(ir.clone(), false, StepFaults::default());
        let (ser, _) = sweep_with(ir.clone(), true, StepFaults::default());
        assert_eq!(text_of(&par), text_of(&ser), "seed {seed}");
        let (a, b) = (network(&ir, m), network(&par.ir, m));
        same_function(&a, &b);
        merged += before - live_gates(&par.ir, m);
    }
    assert!(merged > 0, "the modules have nothing to merge");
}

fn same_function(a: &craft_logic::inc::IncAig, b: &craft_logic::inc::IncAig) {
    let n = a.num_inputs() as usize;
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let ins: Vec<Vec<u64>> = (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            vec![x, x.rotate_left(17)]
        })
        .collect();
    assert_eq!(a.simulate(&ins), b.simulate(&ins));
}

#[test]
fn the_sweep_command_is_the_same_text_at_1_8_and_16_threads() {
    use craft_pass::Pass;
    for seed in [2u64, 7] {
        let text = |threads: usize| {
            let (ir, _, _) = random_module(seed, 12, 4000, 8);
            let mut s = subject(ir, 0);
            // small shards: several in a round, so the threads take different ones
            let mut pass =
                LogicCommand::with_shard_cost(ScriptCommand::Fraig { conflicts: 1000 }, 2_000);
            craft_kernel::run_at(threads, || {
                pass.run(&mut s, &mut env()).unwrap();
            })
            .unwrap();
            text_of(&s)
        };
        let one = text(1);
        for t in [8, 16] {
            assert_eq!(text(t), one, "seed {seed}, {t} threads");
        }
    }
}

/// A budget of 0 conflicts for the first shard leaves the pairs of the shard that need a
/// conflict open, so fewer merges: the budget of the command reaches the call.
#[test]
fn the_budget_of_the_command_reaches_the_calls_of_the_shards() {
    let mut fewer = false;
    for seed in 1..=12u64 {
        let (ir, m, _) = random_module(seed, 10, 160, 6);
        let (full, _) = sweep_with(ir.clone(), false, StepFaults::default());
        let faults = StepFaults::from(HookSwitch::SweepBudgetDropped);
        let (cut, _) = sweep_with(ir, false, faults);
        fewer |= live_gates(&cut.ir, m) > live_gates(&full.ir, m);
    }
    assert!(fewer, "no module needs a conflict for a merge");
}

/// `-C <conflicts>` is the budget of each call of the parallel sweep: with one conflict some pairs
/// stay open that 100000 proves, and the command that ignored the option would give the same
/// network for both.
#[test]
fn a_small_budget_leaves_a_pair_open_that_a_large_one_proves() {
    let mut fewer = 0;
    for seed in 1..=12u64 {
        let (ir, m, _) = random_module(seed, 10, 400, 6);
        let (small, _) = sweep_at(ir.clone(), 1, false, StepFaults::default());
        let (large, _) = sweep_at(ir, 100_000, false, StepFaults::default());
        let (a, b) = (live_gates(&small.ir, m), live_gates(&large.ir, m));
        assert!(
            a >= b,
            "seed {seed}: {a} gates with one conflict, {b} with many"
        );
        fewer += usize::from(a > b);
    }
    assert!(
        fewer > 0,
        "no module needs more than one conflict for a merge"
    );
}

// ---- a four-way multiplexer shape ------------------------------------------------

/// `s ? a : b` as `!(!(s & a) & !(!s & b))`: three gates.
fn mux2(ir: &mut BitIr, m: BModuleId, s: Lit, a: Lit, b: Lit) -> Lit {
    let x = ir.and(m, s, a, None).unwrap();
    let y = ir.and(m, s.not(), b, None).unwrap();
    ir.and(m, x.not(), y.not(), None).unwrap().not()
}

/// A four-way multiplexer of `d0..d3` (each the AND of two inputs) with the selects `s0` and
/// `s1`, the nodes of its nine gates and the data literals.
fn mux4_design() -> (BitIr, BModuleId, Vec<u32>, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let s0 = ir.add_input(m, "s0", 0).unwrap();
    let s1 = ir.add_input(m, "s1", 0).unwrap();
    let mut d = Vec::new();
    for k in 0..4 {
        let a = ir.add_input(m, "a", k).unwrap();
        let b = ir.add_input(m, "b", k).unwrap();
        d.push(ir.and(m, a, b, None).unwrap());
    }
    let before = ir.nodes_of(m).len();
    let lo = mux2(&mut ir, m, s0, d[1], d[0]);
    let hi = mux2(&mut ir, m, s0, d[3], d[2]);
    let root = mux2(&mut ir, m, s1, hi, lo);
    let cone: Vec<u32> = ir.nodes_of(m)[before..].iter().map(|n| n.raw()).collect();
    ir.add_output(m, "o", 0, root).unwrap();
    (ir, m, cone, d)
}
