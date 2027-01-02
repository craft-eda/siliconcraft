//! `resub -K 6 -N 2` on the whole stored body through the rewrite driver (`LogicCommand` for
//! `resub`, `ResubGen` on `BitTarget`): the function is kept, the result is the same
//! at any thread count, a decision that loses a claim is made again in a later wave, and the
//! decisions are those of the port (`craft_logic::resub::evaluate`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; literals read best as a, b, m"
)]

use craft_api::live::Live;
use craft_bit::{BModuleId, BitIr};
use craft_db::Db;
use craft_logic::AigOps as _;
use craft_logic::resub::ResubParams;
use craft_pass::Pass;
use craft_pass::rewrite::{RoundCfg, RoundOut, run_round};
use sc_synth::rewrite::{BitCfg, BitFaults, BitTarget, ResubGen};
use sc_synth::{LogicCommand, ScriptCommand, StepReport};

use super::logic_command::{env, live_gates, random_module, subject};
use super::rewrite_host::truth;

fn text(ir: &BitIr) -> String {
    craft_bit::text::print(ir, &Db::new().snapshot().design)
}

fn run_with(ir: &BitIr, mut pass: LogicCommand) -> (BitIr, StepReport) {
    let mut s = subject(ir.clone(), 0);
    pass.run(&mut s, &mut env()).unwrap();
    (s.ir, pass.report)
}

fn run_host(ir: &BitIr, command: ScriptCommand) -> (BitIr, StepReport) {
    run_with(ir, LogicCommand::new(command))
}

fn run_serial(ir: &BitIr, command: ScriptCommand) -> (BitIr, StepReport) {
    run_with(ir, LogicCommand::serial(command))
}

#[test]
fn the_host_keeps_the_function_and_resubstitutes() {
    let mut total = 0;
    for seed in 1..=16u64 {
        let (ir, m, _) = random_module(seed, 10, 200, 8);
        let want = truth(&ir, m);
        let (after, rep) = run_host(&ir, ScriptCommand::Resub);
        assert_eq!(truth(&after, m), want, "seed {seed}");
        total += rep.spliced;
    }
    assert!(total > 0, "the host replaced nothing on any module");
}

/// The host and the serial loop are two orders of the same decisions: both keep the function, and
/// neither is more than a few percent larger than the other.
#[test]
fn the_host_and_the_serial_loop_keep_the_same_function_and_a_similar_size() {
    let (mut host, mut serial, mut before) = (0usize, 0usize, 0usize);
    for seed in 1..=12u64 {
        let (ir, m, _) = random_module(seed, 12, 600, 8);
        let want = truth(&ir, m);
        let (h, _) = run_host(&ir, ScriptCommand::Resub);
        let (s, _) = run_serial(&ir, ScriptCommand::Resub);
        assert_eq!(truth(&h, m), want, "seed {seed}: host");
        assert_eq!(truth(&s, m), want, "seed {seed}: serial");
        before += live_gates(&ir, m);
        host += live_gates(&h, m);
        serial += live_gates(&s, m);
    }
    assert!(serial < before, "the serial loop replaced nothing");
    assert!(host < before, "the host replaced nothing");
    assert!(
        host.abs_diff(serial) * 50 <= before,
        "host {host} gates, serial {serial}, from {before}"
    );
}

#[test]
fn the_result_is_the_same_text_at_1_8_and_16_threads() {
    for seed in [2u64, 7, 11] {
        // more roots than one wave (256), so there are several waves and retried decisions
        let (ir, _, _) = random_module(seed, 14, 3000, 8);
        let at = |threads: usize| {
            craft_kernel::run_at(threads, || {
                let (after, rep) = run_host(&ir, ScriptCommand::Resub);
                (text(&after), rep.spliced, rep.conflicts)
            })
            .unwrap()
        };
        let one = at(1);
        assert!(one.1 > 0, "seed {seed}: nothing replaced");
        for t in [8, 16] {
            assert_eq!(at(t), one, "seed {seed} at {t} threads");
        }
    }
}

/// One round of the host on the module with waves of `wave` roots, committed.
fn round(ir: &mut BitIr, m: BModuleId, wave: usize, faults: BitFaults) -> RoundOut<u32> {
    let mut t = BitTarget::open(ir, m, BitCfg::default(), &[]).unwrap();
    t.net_mut().start_reverse_levels();
    let mut t = t.without_cuts().with_faults(faults);
    let g = ResubGen::new(ResubParams::new(6, 2)).unwrap();
    let o = run_round(
        &mut t,
        &g,
        &Live::none(),
        None,
        &RoundCfg { claim_wave: wave },
    )
    .unwrap();
    t.finish().unwrap();
    o
}

/// Decisions of one wave that meet (one frees or reads what the other frees) are not applied
/// together: the one with the lower gain is made again in a later wave on the session the first
/// left. On these modules the order of the gains is the order of the ids, so the result is the
/// serial apply, which a wave of one root gives.
#[test]
fn decisions_that_meet_in_a_wave_apply_over_two_waves_like_a_serial_apply() {
    for seed in [2u64, 3, 8, 10, 13, 15, 16, 24] {
        let (ir, m, _) = random_module(seed, 4, 30, 4);
        let (mut wide, mut one) = (ir.clone(), ir.clone());
        let w = round(&mut wide, m, 256, BitFaults::default());
        let s = round(&mut one, m, 1, BitFaults::default());
        assert!(w.conflicts > 0, "seed {seed}: no decisions met");
        assert_eq!(s.conflicts, 0, "seed {seed}: a wave of one root has none");
        assert_eq!(text(&wide), text(&one), "seed {seed}: not the serial apply");
        assert_eq!(truth(&wide, m), truth(&ir, m), "seed {seed}: function");
    }
}

/// `top = x & (x & c)` with `x = a & b` read by an output too, so `resub` replaces `top` by
/// `x & c` (the divisors `x` and `c`, one gate, one gate saved); region 0 holds the three gates
/// and an array read on the gate `w` of its own freezes the region.
fn frozen_region() -> (BitIr, BModuleId) {
    use craft_bit::Lit;
    use craft_core::id::DpRegionId;
    use craft_db::Role;
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let r = Some(DpRegionId::new(0));
    let i: Vec<Lit> = (0..4).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let x = ir.and(m, i[0], i[1], r).unwrap();
    let xc = ir.and(m, x, i[2], r).unwrap();
    let top = ir.and(m, x, xc, r).unwrap();
    let w = ir.and(m, i[2], i[3], r).unwrap();
    ir.add_output(m, "o0", 0, top).unwrap();
    ir.add_output(m, "o1", 0, w).unwrap();
    ir.add_output(m, "o2", 0, x).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::RData(0), w)]);
    (ir, m)
}

#[test]
fn a_frozen_region_is_left_alone_by_the_host_and_resubstituted_without_the_guards() {
    use sc_synth::StepFaults;
    let (ir, m) = frozen_region();
    let run = |faults: StepFaults| {
        super::logic_command::run_one(ir.clone(), ScriptCommand::Resub, faults, None)
    };
    assert_eq!(live_gates(&run(StepFaults::default()).ir, m), 4);
    let thaw = StepFaults {
        thaw: true,
        ..StepFaults::default()
    };
    assert!(live_gates(&run(thaw).ir, m) < 4, "thawed, nothing changed");
}

/// The fanout limit of the port (1000, `Abc_NtkResubstitute`) is asked again at the splice: a
/// decision made on a root with 1000 readers is dropped when a reader has been added since.
/// Only that check refuses it: with `skip_fanout_limit` the splice applies it.
#[test]
fn a_decision_on_a_root_that_got_more_than_1000_readers_is_dropped_at_its_splice() {
    use craft_logic::resub::{ResubParams, Scratch, evaluate};
    use craft_logic::{AigOps as _, Fanouts as _, LocalLit, Prov};
    use craft_pass::rewrite::Target as _;
    use sc_synth::rewrite::{BitRepl, BitWindow};
    let build = || {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let x = ir.and(m, a, b, None).unwrap();
        let xc = ir.and(m, x, c, None).unwrap();
        let top = ir.and(m, x, xc, None).unwrap();
        ir.add_output(m, "x", 0, x).unwrap();
        for k in 0..1000 {
            let e = ir.add_input(m, "e", k + 1).unwrap();
            let g = ir.and(m, top, e, None).unwrap();
            ir.add_output(m, "g", k, g).unwrap();
        }
        (ir, m, top)
    };
    let applied = |faults: BitFaults| {
        let (mut ir, m, top) = build();
        let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[])
            .unwrap()
            .without_cuts()
            .with_faults(faults);
        t.net_mut().start_reverse_levels();
        let root = top.node().raw();
        assert_eq!(t.net().num_fanouts(root), 1000);
        let cand = evaluate(t.net(), root, ResubParams::new(6, 2), &mut Scratch::new()).unwrap();
        let cone = cand.cone(t.net());
        let writes = cand.mffc().to_vec();
        // one more reader of the root, as an earlier splice of the wave may add
        let extra = LocalLit::new(root, false);
        let other = LocalLit::new(1, false);
        t.net_mut().and_prov(extra, other.not(), Prov::default());
        assert_eq!(t.net().num_fanouts(root), 1001);
        let w = BitWindow {
            root,
            cuts: Vec::new(),
        };
        t.splice(&w, BitRepl::Resub { cand, cone, writes })
            .unwrap()
            .is_some()
    };
    assert!(!applied(BitFaults::default()));
    assert!(applied(BitFaults {
        skip_fanout_limit: true,
        ..BitFaults::default()
    }));
}
