//! `refactor` on the whole stored body through the rewrite driver (`LogicCommand` for `refactor`
//! and `refactor -z`, `RefactorGen` on `BitTarget`): the function is kept, the result is the same
//! at any thread count, a decision that loses a claim is made again in a later wave, and the
//! decisions are those of the port (`craft_logic::refactor::evaluate`).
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
use craft_logic::refactor::RefactorParams;
use craft_pass::Pass;
use craft_pass::rewrite::{RoundCfg, RoundOut, run_round};
use sc_synth::rewrite::{BitCfg, BitFaults, BitTarget, RefactorGen};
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
fn the_host_keeps_the_function_and_refactors() {
    let mut total = 0;
    for seed in 1..=16u64 {
        let (ir, m, _) = random_module(seed, 10, 200, 8);
        let want = truth(&ir, m);
        for command in [ScriptCommand::Refactor, ScriptCommand::RefactorZ] {
            let (after, rep) = run_host(&ir, command);
            assert_eq!(truth(&after, m), want, "seed {seed}, {}", command.name());
            total += rep.spliced;
        }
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
        let (h, _) = run_host(&ir, ScriptCommand::Refactor);
        let (s, _) = run_serial(&ir, ScriptCommand::Refactor);
        assert_eq!(truth(&h, m), want, "seed {seed}: host");
        assert_eq!(truth(&s, m), want, "seed {seed}: serial");
        before += live_gates(&ir, m);
        host += live_gates(&h, m);
        serial += live_gates(&s, m);
    }
    assert!(serial < before, "the serial loop refactored nothing");
    assert!(host < before, "the host refactored nothing");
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
        for command in [ScriptCommand::Refactor, ScriptCommand::RefactorZ] {
            let at = |threads: usize| {
                craft_kernel::run_at(threads, || {
                    let (after, rep) = run_host(&ir, command);
                    (text(&after), rep.spliced, rep.conflicts)
                })
                .unwrap()
            };
            let one = at(1);
            assert!(one.1 > 0, "seed {seed}: nothing replaced");
            for t in [8, 16] {
                assert_eq!(at(t), one, "seed {seed}, {} at {t} threads", command.name());
            }
        }
    }
}

/// One round of the host on the module with waves of `wave` roots, committed.
fn round(ir: &mut BitIr, m: BModuleId, wave: usize, faults: BitFaults) -> RoundOut<u32> {
    let mut t = BitTarget::open(ir, m, BitCfg::default(), &[]).unwrap();
    t.net_mut().start_reverse_levels();
    let mut t = t.without_cuts().with_faults(faults);
    let g = RefactorGen::new(RefactorParams::default()).unwrap();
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
    for seed in [5u64, 9, 10, 14, 22, 26, 38, 54, 60] {
        let (ir, m, _) = random_module(seed, 8, 60, 4);
        let (mut wide, mut one) = (ir.clone(), ir.clone());
        let w = round(&mut wide, m, 256, BitFaults::default());
        let s = round(&mut one, m, 1, BitFaults::default());
        assert!(w.conflicts > 0, "seed {seed}: no decisions met");
        assert_eq!(s.conflicts, 0, "seed {seed}: a wave of one root has none");
        assert_eq!(text(&wide), text(&one), "seed {seed}: not the serial apply");
        assert_eq!(truth(&wide, m), truth(&ir, m), "seed {seed}: function");
    }
}

/// The cone of `o0` is redundant (`(a & b) & (a & c)` over `a & b & c`), so `refactor` rewrites
/// it; region 0 holds it and an array read on a gate of its own freezes the region.
fn frozen_region() -> (BitIr, BModuleId) {
    use craft_bit::Lit;
    use craft_core::id::DpRegionId;
    use craft_db::Role;
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let r = Some(DpRegionId::new(0));
    let i: Vec<Lit> = (0..4).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let ab = ir.and(m, i[0], i[1], r).unwrap();
    let ac = ir.and(m, i[0], i[2], r).unwrap();
    let top = ir.and(m, ab, ac, r).unwrap();
    let w = ir.and(m, i[2], i[3], r).unwrap();
    ir.add_output(m, "o0", 0, top).unwrap();
    ir.add_output(m, "o1", 0, w).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::RData(0), w)]);
    (ir, m)
}

#[test]
fn a_frozen_region_is_left_alone_by_the_host_and_refactored_without_the_guards() {
    use sc_synth::StepFaults;
    let (ir, m) = frozen_region();
    let run = |faults: StepFaults| {
        super::logic_command::run_one(ir.clone(), ScriptCommand::Refactor, faults, None)
    };
    assert_eq!(live_gates(&run(StepFaults::default()).ir, m), 4);
    let thaw = StepFaults {
        thaw: true,
        ..StepFaults::default()
    };
    assert!(live_gates(&run(thaw).ir, m) < 4, "thawed, nothing changed");
}
