//! The register correspondence (`synth.scorr`): constants and equal or opposite registers
//! found by simulation and proved by induction.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use crate::common::fixture::inline_flat;
use craft_bit::{BModuleId, BitIr, DffSpec, Lit, SetReset};
use craft_db::DpRegionTable;
use craft_kernel::Env;
use craft_pass::run_pass;
use craft_sat::Budget;
use sc_check::CheckOpts;
use sc_synth::{BitRefinement, BitSubject, Dce, GoldBase, HoldInputs, Scorr, ScorrFault};

use super::flat_sweep::{design, flat_top, names, same_behaviour_from};

fn env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "sweep".into();
    env.seed = 1;
    env
}

/// The run of the tests: `rst_n` is the reset (active low) and the reset phase is one step.
fn inputs(steps: u32) -> HoldInputs {
    HoldInputs {
        resets: vec![("rst_n".to_owned(), false)],
        reset_steps: steps,
        ..HoldInputs::default()
    }
}

fn opts() -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(2000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    }
}

/// The module with the inputs `clk`, `rst_n`, `en`, `x`; `body` adds registers and returns the
/// output literals `y0`, `y1`, ...
fn module(body: impl FnOnce(&mut BitIr, BModuleId, [Lit; 4]) -> Vec<Lit>) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins = [
        ir.add_input(m, "clk", 0).unwrap(),
        ir.add_input(m, "rst_n", 0).unwrap(),
        ir.add_input(m, "en", 0).unwrap(),
        ir.add_input(m, "x", 0).unwrap(),
    ];
    for (i, l) in body(&mut ir, m, ins).into_iter().enumerate() {
        ir.add_output(m, &format!("y{i}"), 0, l).unwrap();
    }
    (ir, m)
}

fn dff(ir: &mut BitIr, m: BModuleId, name: &str, spec: DffSpec) -> Lit {
    ir.dff(m, spec, name, None).unwrap().1
}

fn plain(clk: Lit, d: Lit, en: Option<Lit>) -> DffSpec {
    DffSpec {
        clk,
        d,
        en,
        async_ctrl: None,
        sync_ctrl: None,
    }
}

fn reset(clk: Lit, rst: Lit, d: Lit, en: Option<Lit>, sr: SetReset) -> DffSpec {
    DffSpec {
        clk,
        d,
        en,
        async_ctrl: Some((rst.not(), sr)),
        sync_ctrl: None,
    }
}

/// A literal that is always 0 and that no folding at construction sees: `(en & x) & (en & !x)`.
fn never(ir: &mut BitIr, m: BModuleId, en: Lit, x: Lit) -> Lit {
    let a = ir.and(m, en, x, None).unwrap();
    let b = ir.and(m, en, x.not(), None).unwrap();
    ir.and(m, a, b, None).unwrap()
}

struct Run {
    s: BitSubject,
    pass: Scorr,
    removed: u32,
}

/// The pass through the runner (verify, pass, verify, self-check), then the removal of what
/// nothing reads.
fn run(ir: BitIr, top: BModuleId) -> Run {
    run_steps(ir, top, 1)
}

/// [`run`] with `equiv.reset_steps` of `steps`.
fn run_steps(ir: BitIr, top: BModuleId, steps: u32) -> Run {
    run_on(ir.clone(), ir, top, steps, false)
}

/// The pass on `ir` with the base asked on `gold`: the circuit before the substitutions that
/// `ir` has (the hold step, runs before). `flat` says that both are the flat body.
fn run_on(gold: BitIr, ir: BitIr, top: BModuleId, steps: u32, flat: bool) -> Run {
    run_seeded(gold, ir, top, (steps, flat), 7, None)
}

/// [`run_on`] with the seed of the simulation and a fault.
fn run_seeded(
    gold: BitIr,
    ir: BitIr,
    top: BModuleId,
    steps_flat: (u32, bool),
    seed: u64,
    fault: Option<ScorrFault>,
) -> Run {
    run_opts(
        gold,
        ir,
        top,
        steps_flat,
        CheckOpts { seed, ..opts() },
        fault,
    )
}

/// [`run_seeded`] with the options of the check.
fn run_opts(
    gold: BitIr,
    ir: BitIr,
    top: BModuleId,
    steps_flat: (u32, bool),
    o: CheckOpts,
    fault: Option<ScorrFault>,
) -> Run {
    try_run_opts(gold, ir, top, steps_flat, o, fault).unwrap()
}

/// [`run_opts`] that gives the error of the pass instead of panicking on it.
fn try_run_opts(
    gold: BitIr,
    ir: BitIr,
    top: BModuleId,
    (steps, flat): (u32, bool),
    o: CheckOpts,
    fault: Option<ScorrFault>,
) -> Result<Run, craft_api::diag::Diagnostic> {
    let occ = flat.then(|| sc_synth::Placement::Flat(sc_synth::Occurrences::new()));
    let gold = std::sync::Arc::new(GoldBase::new(gold, &inputs(steps), &[], occ).unwrap());
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![top],
        kept: vec![],
    };
    let (pass, refinement) = Scorr::new(o, gold, flat);
    let mut pass = match fault {
        Some(f) => pass.with_fault(f),
        None => pass,
    };
    run_pass(&mut env(), &mut pass, &mut s, &refinement)?;
    let mut rm = Dce::default();
    run_pass(&mut env(), &mut rm, &mut s, &BitRefinement)?;
    Ok(Run {
        s,
        pass,
        removed: rm.registers(),
    })
}

fn top_of(ir: &BitIr) -> BModuleId {
    ir.modules()[0]
}

#[test]
fn a_register_stuck_at_its_reset_value_behind_an_enable_that_is_never_set() {
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let n = never(ir, m, en, x);
        let q = dff(ir, m, "q", reset(clk, rst, x, Some(n), SetReset::Reset));
        let y = ir.xor(m, q, x, None).unwrap();
        vec![y]
    });
    let r = run(ir.clone(), m);
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), Vec::<String>::new());
    assert_eq!((r.pass.constants(), r.pass.merged(), r.removed), (1, 0, 1));
    assert!(same_behaviour_from(0, (&ir, m), (&r.s.ir, top_of(&r.s.ir))));
}

#[test]
fn a_chain_where_each_register_is_constant_only_given_the_one_before() {
    // `q1` never loads; `q2` loads only while `q1` is 1; `q3` only while `q2` is 1. Each is
    // constant 0 only if the one before is, so the proof of `q3` needs the assumptions on
    // `q2` and `q1` together.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let n = never(ir, m, en, x);
        let q1 = dff(ir, m, "q1", reset(clk, rst, x, Some(n), SetReset::Reset));
        let e2 = ir.and(m, q1, en, None).unwrap();
        let q2 = dff(ir, m, "q2", reset(clk, rst, x, Some(e2), SetReset::Reset));
        let e3 = ir.and(m, q2, en, None).unwrap();
        let q3 = dff(ir, m, "q3", reset(clk, rst, x, Some(e3), SetReset::Reset));
        let a = ir.xor(m, q1, q2, None).unwrap();
        let y = ir.xor(m, a, q3, None).unwrap();
        vec![y]
    });
    let r = run(ir.clone(), m);
    assert_eq!(r.pass.constants(), 3);
    assert_eq!(r.removed, 3);
    assert!(same_behaviour_from(0, (&ir, m), (&r.s.ir, top_of(&r.s.ir))));
}

#[test]
fn two_equal_registers_are_merged() {
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let a = dff(ir, m, "a", reset(clk, rst, x, Some(en), SetReset::Reset));
        let b = dff(ir, m, "b", reset(clk, rst, x, Some(en), SetReset::Reset));
        let y = ir.and(m, a, b, None).unwrap();
        let z = ir.xor(m, a, b, None).unwrap();
        vec![y, z]
    });
    let r = run(ir.clone(), m);
    assert_eq!((r.pass.constants(), r.pass.merged(), r.removed), (0, 1, 1));
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["a"]);
    assert!(same_behaviour_from(0, (&ir, m), (&r.s.ir, top_of(&r.s.ir))));
}

#[test]
fn two_opposite_registers_are_merged_through_a_complement() {
    // `a` resets to 0 and `b` to 1, both load `x` and `!x`: `b` is `!a` in every state they
    // reach.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let a = dff(ir, m, "a", reset(clk, rst, x, Some(en), SetReset::Reset));
        let b = dff(
            ir,
            m,
            "b",
            reset(clk, rst, x.not(), Some(en), SetReset::Set),
        );
        let y = ir.and(m, a, b, None).unwrap();
        let z = ir.xor(m, a, b, None).unwrap();
        vec![y, z]
    });
    let r = run(ir.clone(), m);
    assert_eq!((r.pass.constants(), r.pass.merged(), r.removed), (0, 1, 1));
    // `a & !a` is 0 and `a ^ !a` is 1 in every cycle. The start of `b` in the reference
    // evaluator is 0, not its set value, so the first cycles (until `en` has loaded both) are
    // left out: a start the relation removes.
    assert!(same_behaviour_from(
        20,
        (&ir, m),
        (&r.s.ir, top_of(&r.s.ir))
    ));
}

#[test]
fn a_candidate_that_simulation_suggests_and_induction_refutes_is_dropped() {
    // `q` loads 1 when 40 inputs are all 1: random simulation never sees it, so `q` is a
    // constant candidate. The induction finds the step that loads it.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let mut ins = vec![en, x];
        for i in 0..38 {
            ins.push(ir.add_input(m, &format!("w{i}"), 0).unwrap());
        }
        let mut t = ins[0];
        for &l in &ins[1..] {
            t = ir.and(m, t, l, None).unwrap();
        }
        let q = dff(ir, m, "q", reset(clk, rst, t, None, SetReset::Reset));
        vec![q]
    });
    let r = run(ir, m);
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["q"]);
    let s = &r.pass.modules[0];
    assert_eq!((s.candidate_const, s.proved_const, s.refuted), (1, 0, 1));
}

#[test]
fn a_register_without_a_reset_that_never_changes_is_no_constant_because_its_start_is_free() {
    // `q` holds whatever it started at. The relations are claimed from the end of the reset
    // phase on, and a free start has no value there that a constant could be, so the base fails.
    let (ir, m) = module(|ir, m, [clk, _rst, en, x]| {
        let n = never(ir, m, en, x);
        let q = dff(ir, m, "q", plain(clk, x, Some(n)));
        let y = ir.xor(m, q, x, None).unwrap();
        vec![y]
    });
    let r = run(ir, m);
    assert_eq!((r.pass.constants(), r.removed), (0, 0));
    assert_eq!(r.pass.modules[0].refuted, 1, "{:?}", r.pass.modules[0]);
}

#[test]
fn two_registers_without_a_reset_that_load_every_cycle_are_merged() {
    // Both load `x` in every cycle: equal after the first step, whatever they started at.
    let (ir, m) = module(|ir, m, [clk, _rst, _en, x]| {
        let a = dff(ir, m, "a", plain(clk, x, None));
        let b = dff(ir, m, "b", plain(clk, x, None));
        let y = ir.xor(m, a, b, None).unwrap();
        vec![y]
    });
    let r = run(ir.clone(), m);
    assert_eq!((r.pass.merged(), r.removed), (1, 1));
    // With no step of the reset phase the state is the free start: nothing holds there.
    let r0 = run_steps(ir, m, 0);
    assert_eq!((r0.pass.merged(), r0.removed), (0, 0));
}

#[test]
fn two_registers_without_a_reset_that_load_on_an_enable_are_not_merged() {
    // With `en` low in the first step they keep their different starts.
    let (ir, m) = module(|ir, m, [clk, _rst, en, x]| {
        let a = dff(ir, m, "a", plain(clk, x, Some(en)));
        let b = dff(ir, m, "b", plain(clk, x, Some(en)));
        let y = ir.xor(m, a, b, None).unwrap();
        vec![y]
    });
    let r = run(ir, m);
    assert_eq!((r.pass.merged(), r.removed), (0, 0));
}

#[test]
fn registers_on_different_clocks_or_controls_are_not_merged() {
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let clk2 = ir.add_input(m, "clk2", 0).unwrap();
        let a = dff(ir, m, "a", reset(clk, rst, x, Some(en), SetReset::Reset));
        let b = dff(ir, m, "b", reset(clk2, rst, x, Some(en), SetReset::Reset));
        let c = dff(ir, m, "c", plain(clk, x, Some(en)));
        let y = ir.xor(m, a, b, None).unwrap();
        vec![y, c]
    });
    let r = run(ir, m);
    assert_eq!((r.pass.constants(), r.pass.merged(), r.removed), (0, 0, 0));
}

#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let got = craft_kernel::determinism_check(|| {
        let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
            let n = never(ir, m, en, x);
            let q = dff(ir, m, "q", reset(clk, rst, x, Some(n), SetReset::Reset));
            let a = dff(ir, m, "a", reset(clk, rst, x, Some(en), SetReset::Reset));
            let b = dff(ir, m, "b", reset(clk, rst, x, Some(en), SetReset::Reset));
            let y = ir.xor(m, q, a, None).unwrap();
            vec![y, b]
        });
        let r = run(ir, m);
        (
            names(&r.s.ir, top_of(&r.s.ir)),
            r.pass.constants(),
            r.pass.merged(),
            r.pass.modules[0].clone(),
        )
    });
    assert_eq!((got.1, got.2), (1, 1));
}

#[test]
fn the_flat_body_behaves_as_the_hierarchy() {
    // `u1.d` is 0, so after the inline `u1/q` only ever loads 0 and `u1/p` follows it: both
    // are the constant 0, a chain, while `u2` keeps its registers.
    let (ir, top) = design();
    let flat = inline_flat(&ir, top).unwrap();
    let t = flat_top(&flat);
    assert!(names(&flat, t).contains(&"u1/q".to_owned()));
    let r = run_on(flat.clone(), flat, t, 1, true);
    // The chain `u1/q`, `u1/p` goes (and the constants of the other registers with it); the
    // instance `u2` keeps `q` and `p`.
    let left = names(&r.s.ir, t);
    assert!(
        !left.contains(&"u1/q".to_owned()) && !left.contains(&"u1/p".to_owned()),
        "{left:?}"
    );
    assert!(
        left.contains(&"u2/q".to_owned()) && left.contains(&"u2/p".to_owned()),
        "{left:?}"
    );
    assert!(r.pass.constants() >= 2);
    assert!(same_behaviour_from(0, (&ir, top), (&r.s.ir, t)));
    // `q` and `p` of the leaf alone are not constant: its inputs are free.
    let leaf = run(ir.clone(), top);
    let leaf_m = leaf.s.ir.modules()[0];
    let kept = names(&leaf.s.ir, leaf_m);
    assert!(
        kept.contains(&"q".to_owned()) && kept.contains(&"p".to_owned()),
        "{kept:?}"
    );
}

#[test]
fn a_class_whose_first_register_differs_still_merges_the_others() {
    // `c` (the first of the class) loads `x` except when 40 inputs are all 1, which the
    // simulation never draws, so `c`, `a` and `b` fall into one class. `a` and `b` are not
    // equal to `c`, but they are equal to each other: they are tried against each other once
    // the first representative is refuted.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let rare = ir.and(m, t, x, None).unwrap();
        let dc = ir.xor(m, x, rare, None).unwrap();
        let c = dff(ir, m, "c", reset(clk, rst, dc, None, SetReset::Reset));
        let a = dff(ir, m, "a", reset(clk, rst, x, None, SetReset::Reset));
        let b = dff(ir, m, "b", reset(clk, rst, x, None, SetReset::Reset));
        let y = ir.xor(m, a, b, None).unwrap();
        vec![y, c]
    });
    let r = run(ir, m);
    assert_eq!((r.pass.merged(), r.removed), (1, 1));
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["a", "c"]);
}

#[test]
fn a_relation_that_holds_only_after_a_hold_constant_was_put_in_is_refused() {
    // Gold: `h` resets to 0 and never loads, `x <= h`. The hold step replaces `h` by 0, so the
    // pass sees `x <= 0` and finds `x == 0`. In gold `x` after one step is `h` of the start,
    // which is free, so with one step of the reset phase the relation does not hold from step
    // 1 on whatever the start was; with two steps `h` is 0 after the first. (`h` has a
    // synchronous reset: an asynchronous one shows its value in step 0 and needs one step less.)
    let (gold, m) = module(|ir, m, [clk, rst, en, x]| {
        let n = never(ir, m, en, x);
        let h = dff(
            ir,
            m,
            "h",
            DffSpec {
                clk,
                d: x,
                en: Some(n),
                async_ctrl: None,
                sync_ctrl: Some((rst.not(), SetReset::Reset)),
            },
        );
        let q = dff(ir, m, "xr", plain(clk, h, None));
        vec![q]
    });
    let (reduced, _) = module(|ir, m, [clk, _rst, _en, _x]| {
        let q = dff(ir, m, "xr", plain(clk, Lit::FALSE, None));
        vec![q]
    });
    let one = run_on(gold.clone(), reduced.clone(), m, 1, false);
    assert_eq!((one.pass.constants(), one.removed), (0, 0));
    let two = run_on(gold, reduced, m, 2, false);
    assert_eq!((two.pass.constants(), two.removed), (1, 1));
}

#[test]
fn a_register_behind_an_asynchronous_reset_register_is_constant_after_one_reset_step() {
    // `h` resets to 0 asynchronously and never loads; `xr` reads it. An asynchronous control
    // acts on `q` in the step it is active (as `seq::lower_async` does for sign-off), so `h` is
    // 0 in step 0 and `xr` is 0 in step 1 with `equiv.reset_steps` = 1.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let n = never(ir, m, en, x);
        let h = dff(ir, m, "h", reset(clk, rst, x, Some(n), SetReset::Reset));
        let q = dff(ir, m, "xr", plain(clk, h, None));
        vec![q]
    });
    let r = run_steps(ir, m, 1);
    assert_eq!((r.pass.constants(), r.removed), (2, 2));
}

#[test]
fn a_reset_that_passes_through_an_asynchronous_register_needs_no_extra_step() {
    // `rst_n` async-resets `f` (which loads 1); `f` async-resets `g`, which never loads; `xr`
    // reads `g`. Port to `f` to `g`: both asynchronous stages act in step 0, so `g` is 0 in
    // step 0 and `xr` is 0 in step 1 (cva6: `rst_ni` to `rst_uarch_n` to the cache).
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let n = never(ir, m, en, x);
        let f = dff(
            ir,
            m,
            "f",
            reset(clk, rst, Lit::TRUE, None, SetReset::Reset),
        );
        let g = dff(ir, m, "g", reset(clk, f, x, Some(n), SetReset::Reset));
        let q = dff(ir, m, "xr", plain(clk, g, None));
        vec![q, f]
    });
    let r = run_steps(ir, m, 1);
    assert_eq!((r.pass.constants(), r.removed), (2, 2));
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["f"]);
}

#[test]
fn a_reader_of_an_asynchronous_flop_sees_the_reset_value_in_the_step_of_the_reset() {
    // `a` loads free data and is reset asynchronously by `rst_n`; `x <= a & !rst_n` reads the
    // output of `a` in the steps where the reset is active, where it shows the reset value 0
    // whatever `a` stored: `x` is the constant 0 in every step (the stored value of `a` is
    // free, so no reader of the stored value could say so). The twin with a plain flop has no
    // such constant. The simulation, the base and the induction step each need the same-step
    // model for this: reading the stored value in any of them gives no constant.
    let (ir, m) = module(|ir, m, [clk, rst, _en, x]| {
        let a = dff(ir, m, "a", reset(clk, rst, x, None, SetReset::Reset));
        let active = ir.and(m, a, rst.not(), None).unwrap();
        let q = dff(ir, m, "xr", plain(clk, active, None));
        vec![q, a]
    });
    let r = run_steps(ir, m, 1);
    assert_eq!(r.pass.constants(), 1);
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["a"]);
    let (ir, m) = module(|ir, m, [clk, rst, _en, x]| {
        let a = dff(ir, m, "a", plain(clk, x, None));
        let active = ir.and(m, a, rst.not(), None).unwrap();
        let q = dff(ir, m, "xr", plain(clk, active, None));
        vec![q, a]
    });
    let r = run_steps(ir, m, 1);
    assert_eq!(r.pass.constants(), 0);
}

#[test]
fn a_flop_whose_asynchronous_control_reads_its_own_output_is_cut_and_the_rest_is_swept() {
    // `c` clears itself: `clr = c & x`, an asynchronous reset. The control and the output have
    // no order, so the pass reads the output of `c` as a free value (`SYN1120`, one flop) and
    // goes on: `h`, held at its reset value, and `xr`, which reads it, are still found.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let n = never(ir, m, en, x);
        let h = dff(ir, m, "h", reset(clk, rst, x, Some(n), SetReset::Reset));
        let xr = dff(ir, m, "xr", plain(clk, h, None));
        let ph = ir.and(m, Lit::TRUE, Lit::TRUE, None).unwrap();
        let c = dff(
            ir,
            m,
            "c",
            DffSpec {
                clk,
                d: x,
                en: None,
                async_ctrl: Some((ph, SetReset::Reset)),
                sync_ctrl: None,
            },
        );
        let clr = ir.and(m, c, x, None).unwrap();
        ir.resolve_placeholders(&[(ph.node(), clr)]).unwrap();
        vec![xr, c]
    });
    let r = run_steps(ir, m, 1);
    assert_eq!((r.pass.constants(), r.removed), (2, 2));
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["c"]);
    let sweep = &r.pass.modules[0];
    assert_eq!(sweep.async_loops, 1);
    assert_eq!(sweep.async_loop_names.len(), 1);
    let notes = r.pass.notes();
    let note = notes
        .iter()
        .find(|d| d.code().as_str() == "SYN1120")
        .expect("the note of the cut flop");
    assert!(note.message.contains("1 flops"), "{}", note.message);
}

#[test]
fn a_synchronous_reset_derived_from_a_register_takes_one_more_step() {
    // `f` async-resets (loads 1); `g` has a synchronous reset on `f` and never loads; `xr`
    // reads `g`. The synchronous reset takes effect at the next step: `g` is 0 from step 1
    // (a constant at `equiv.reset_steps` = 1), `xr` from step 2.
    let build = || {
        module(|ir, m, [clk, rst, en, x]| {
            let n = never(ir, m, en, x);
            let f = dff(
                ir,
                m,
                "f",
                reset(clk, rst, Lit::TRUE, None, SetReset::Reset),
            );
            let g = dff(
                ir,
                m,
                "g",
                DffSpec {
                    clk,
                    d: x,
                    en: Some(n),
                    async_ctrl: None,
                    sync_ctrl: Some((f.not(), SetReset::Reset)),
                },
            );
            let q = dff(ir, m, "xr", plain(clk, g, None));
            vec![q, f]
        })
    };
    let (ir, m) = build();
    let one = run_steps(ir, m, 1);
    assert_eq!(one.pass.constants(), 1);
    let (ir, m) = build();
    let two = run_steps(ir, m, 2);
    assert_eq!(two.pass.constants(), 2);
}

#[test]
fn the_register_correspondence_is_on_by_default() {
    let def = sc_synth::dev_knob_defs()
        .into_iter()
        .find(|d| d.name == "synth.scorr")
        .expect("the knob is declared");
    assert_eq!(def.default, craft_api::knob::KnobValue::Bool(true));
}

/// A flush after the reset: `f0..f23` are set by the reset and shift a 0 in, so a lane that
/// does not see the reset for 24 steps has them at 0; `m0` and `m1` load an input unless the
/// flush is on, and `z` is a true constant. The run with the reset drawn at random never lets
/// the flush end, so `m0` and `m1` look constant in it; the run with the reset held after the
/// reset phase lets it end, so they vary there, and the chain is 0 there while it varies in the
/// first run. A candidate holds in both: `z` is the one.
#[test]
fn a_flush_after_the_reset_is_no_constant_candidate_and_a_true_constant_stays() {
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let n = never(ir, m, en, x);
        let mut outs = Vec::new();
        let mut prev = n;
        for k in 0..24 {
            let q = dff(
                ir,
                m,
                &format!("f{k}"),
                reset(clk, rst, prev, None, SetReset::Set),
            );
            outs.push(q);
            prev = q;
        }
        let busy = prev;
        for (k, i) in [x, en].into_iter().enumerate() {
            let d = ir.and(m, i, busy.not(), None).unwrap();
            let q = dff(
                ir,
                m,
                &format!("m{k}"),
                reset(clk, rst, d, None, SetReset::Reset),
            );
            outs.push(q);
        }
        let z = dff(ir, m, "z", reset(clk, rst, n, None, SetReset::Reset));
        outs.push(z);
        outs
    });
    let r = run(ir, m);
    let s = &r.pass.modules[0];
    // Only `z` is a constant candidate (the chain varies in the first run, `m0` and `m1` in the
    // second), and the induction proves it.
    assert_eq!((s.candidate_const, s.proved_const), (1, 1), "{s:?}");
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)).len(), 26);
    // The run is long enough for the flush to end.
    assert!(s.sim_steps >= 512, "{s:?}");
}

/// One simulation class of many reset-to-0 members that hold distinct functions: one member
/// stays distinct from every other under its enable and data cone, while a pair shares its
/// expression. With counterexample splitting the module resolves in well under `RETRIES` (64)
/// rounds and merges the true twin while leaving the distinct members apart.
#[test]
fn false_class_with_many_reset_members_resolves_via_cex_splitting() {
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let mut rare = en;
        for k in 0..20 {
            let ki = ir.add_input(m, &format!("k{k}"), 0).unwrap();
            rare = ir.and(m, rare, ki, None).unwrap();
        }
        let mut inputs = vec![x];
        for k in 0..10 {
            inputs.push(ir.add_input(m, &format!("a{k}"), 0).unwrap());
        }
        // Build 40 distinct expressions `x ^ (rare & (a & !b))` reset to 0 on `rst`.
        // Since `rare` stays 0 during simulation (`2^-21`) while `x` toggles, all 41 flops
        // land in one non-constant merge class (`candidate_merge == 40`); SAT extracts
        // `rare = 1` models and the exact refinement separates them without O(K^2) retries.
        let mut outs = Vec::new();
        for i in 0..40 {
            let a_idx = i % inputs.len();
            let b_idx = (a_idx + 1 + i / inputs.len()) % inputs.len();
            let g = ir.and(m, inputs[a_idx], inputs[b_idx].not(), None).unwrap();
            let gated = ir.and(m, rare, g, None).unwrap();
            let d = ir.xor(m, x, gated, None).unwrap();
            let q = dff(
                ir,
                m,
                &format!("d{i}"),
                reset(clk, rst, d, None, SetReset::Reset),
            );
            outs.push(q);
            if i == 17 {
                let twin = dff(ir, m, "twin", reset(clk, rst, d, None, SetReset::Reset));
                outs.push(twin);
            }
        }
        outs
    });
    let r = run_steps(ir, m, 1);
    let s = &r.pass.modules[0];
    assert_eq!(
        s.candidate_merge, 40,
        "all 41 flops share one sim class: {s:?}"
    );
    assert_eq!(s.proved_merge, 1, "twin of d17 merged: {s:?}");
    assert_eq!(s.proved_const, 0, "{s:?}");
    assert!(
        s.calls < 150,
        "CEX splitting avoids O(K^2) retry calls: {s:?}"
    );
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)).len(), 40);
}

/// Two registers without a reset that load the same parity of `n` inputs, summed in a chain and
/// in a balanced tree: equal by induction, and a hard question for a solver with no conflicts.
fn parity_pair(n: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let xs: Vec<Lit> = (0..n)
        .map(|i| ir.add_input(m, &format!("x{i}"), 0).unwrap())
        .collect();
    let mut chain = xs[0];
    for &x in &xs[1..] {
        chain = ir.xor(m, chain, x, None).unwrap();
    }
    let mut level = xs.clone();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|c| match c {
                [a, b] => ir.xor(m, *a, *b, None).unwrap(),
                [a] => *a,
                _ => unreachable!(),
            })
            .collect();
    }
    let a = dff(&mut ir, m, "a", plain(clk, chain, None));
    let b = dff(&mut ir, m, "b", plain(clk, level[0], None));
    ir.add_output(m, "ya", 0, a).unwrap();
    ir.add_output(m, "yb", 0, b).unwrap();
    (ir, m)
}

/// The pass on `ir` with the budget of `opts()` and its self-check with `starved`.
fn run_with_reproof(
    ir: BitIr,
    top: BModuleId,
    starved: Budget,
) -> (Scorr, sc_synth::SeqRefinement) {
    run_with_budgets(ir, top, Budget::conflicts(2000), starved)
}

/// The pass with `budget` and its self-check with `reproof`.
fn run_with_budgets(
    ir: BitIr,
    top: BModuleId,
    budget: Budget,
    reproof: Budget,
) -> (Scorr, sc_synth::SeqRefinement) {
    let gold = std::sync::Arc::new(GoldBase::new(ir.clone(), &inputs(1), &[], None).unwrap());
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![top],
        kept: vec![],
    };
    let (mut pass, refinement) = Scorr::new(CheckOpts { budget, ..opts() }, gold, false);
    let refinement = refinement.with_budget(reproof);
    run_pass(&mut env(), &mut pass, &mut s, &refinement).unwrap();
    (pass, refinement)
}

#[test]
fn a_relation_the_self_check_cannot_decide_again_is_a_warning_and_a_count() {
    let (ir, m) = parity_pair(14);
    let (pass, check) = run_with_reproof(ir, m, Budget::conflicts(0));
    assert_eq!(pass.merged(), 1, "the pass proved the pair itself");
    assert_eq!(check.undecided(), 1);
    let notes = check.notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "SYN1121");
    assert!(
        notes[0].message.contains("module top: 1 of the relations"),
        "{}",
        notes[0].message
    );
}

#[test]
fn a_relation_the_self_check_decides_again_is_no_note() {
    let (ir, m) = parity_pair(14);
    let (pass, check) = run_with_reproof(ir, m, Budget::conflicts(2000));
    assert_eq!(pass.merged(), 1);
    assert_eq!((check.undecided(), check.notes().len()), (0, 0));
}

/// `a` and `b` load `x` only when 38 inputs are all 1, which the simulation never draws, so
/// both stay 0 in it and are constant candidates; `c` loads the complement of `x` under the
/// same condition. They are no constants, `a` equals `b`, and `c` differs from both.
fn rare_loads() -> (BitIr, BModuleId) {
    module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let da = ir.and(m, t, x, None).unwrap();
        let dc = ir.and(m, t, x.not(), None).unwrap();
        let a = dff(ir, m, "a", reset(clk, rst, da, None, SetReset::Reset));
        let b = dff(ir, m, "b", reset(clk, rst, da, None, SetReset::Reset));
        let c = dff(ir, m, "c", reset(clk, rst, dc, None, SetReset::Reset));
        let y = ir.xor(m, a, c, None).unwrap();
        vec![y, b]
    })
}

#[test]
fn registers_that_never_toggle_in_the_simulation_are_still_merged_whatever_the_seed() {
    // Whatever the seed, the three registers are one constant class in the simulation. The
    // induction refutes the constant; the class is then split by counterexample, which leaves
    // `a == b` and `c` alone, so the result does not depend on what the simulation toggled.
    for seed in [1, 2, 3, 0x5eed] {
        let (ir, m) = rare_loads();
        let r = run_seeded(ir.clone(), ir, m, (1, false), seed, None);
        assert_eq!(
            (r.pass.constants(), r.pass.merged(), r.removed),
            (0, 1, 1),
            "seed {seed}"
        );
        assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["a", "c"], "seed {seed}");
    }
}

#[test]
fn a_refuted_constant_that_is_not_retried_loses_the_merge() {
    // The mutation of the test above: with the retry of refuted constants dropped, the pair
    // is lost.
    let (ir, m) = rare_loads();
    let r = run_seeded(
        ir.clone(),
        ir,
        m,
        (1, false),
        1,
        Some(ScorrFault::DropRefutedConstants),
    );
    assert_eq!((r.pass.constants(), r.pass.merged()), (0, 0));
}

#[test]
fn the_retry_of_refuted_constants_is_the_same_at_any_thread_count() {
    let got = craft_kernel::determinism_check(|| {
        let (ir, m) = rare_loads();
        let r = run_seeded(ir.clone(), ir, m, (1, false), 3, None);
        (
            names(&r.s.ir, top_of(&r.s.ir)),
            r.pass.merged(),
            r.pass.modules[0].clone(),
        )
    });
    assert_eq!(got.1, 1);
}

#[test]
fn many_registers_with_rare_distinct_enables_are_classed_in_three_attempts() {
    // Twenty registers that never load in the simulation (the enable of each is `t & s_i`, `t`
    // the AND of 38 inputs), in ten pairs that share one `s`: all are one constant class in the
    // simulation, the induction refutes the constant of every one at once, and the exact
    // refinement of the class gives the ten pairs in one more fixed point, whatever the seed.
    for seed in [1, 2, 3] {
        let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
            let mut t = en;
            for i in 0..38 {
                let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
                t = ir.and(m, t, w, None).unwrap();
            }
            let mut outs = Vec::new();
            for i in 0..10 {
                let s = ir.add_input(m, &format!("s{i}"), 0).unwrap();
                let e = ir.and(m, t, s, None).unwrap();
                for half in ["a", "b"] {
                    let name = format!("q{i}{half}");
                    outs.push(dff(
                        ir,
                        m,
                        &name,
                        reset(clk, rst, x, Some(e), SetReset::Reset),
                    ));
                }
            }
            outs
        });
        let r = run_seeded(ir.clone(), ir, m, (1, false), seed, None);
        let sweep = &r.pass.modules[0];
        assert_eq!(
            (r.pass.constants(), r.pass.merged(), r.removed),
            (0, 10, 10),
            "seed {seed}"
        );
        assert!(
            sweep.attempts <= 3,
            "seed {seed}: {} attempts",
            sweep.attempts
        );
    }
}

/// `a` and `b` load `x` when `n` inputs and `en` are all 1: a condition that the simulation draws
/// in some seeds and not in others.
fn chance_loads(n: usize) -> (BitIr, BModuleId) {
    module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..n {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let d = ir.and(m, t, x, None).unwrap();
        let a = dff(ir, m, "a", reset(clk, rst, d, None, SetReset::Reset));
        let b = dff(ir, m, "b", reset(clk, rst, d, None, SetReset::Reset));
        vec![a, b]
    })
}

#[test]
fn a_pair_that_toggles_under_one_seed_and_not_under_another_is_merged_under_both() {
    // The loads need 15 inputs at 1 together: some seeds draw them (the pair is no constant
    // candidate), others never do (it is one), and the merged set is the same.
    let mut candidates = std::collections::BTreeSet::new();
    for seed in 1..=32 {
        let (ir, m) = chance_loads(15);
        let r = run_seeded(ir.clone(), ir, m, (1, false), seed, None);
        assert_eq!(r.pass.merged(), 1, "seed {seed}");
        assert_eq!(r.removed, 1, "seed {seed}");
        candidates.insert(r.pass.modules[0].candidate_const);
    }
    assert!(
        candidates.contains(&0) && candidates.iter().any(|&c| c > 0),
        "the seeds must differ in what they toggle: {candidates:?}"
    );
}

/// Two classes on two clocks. `y0` and `y1` load `a` and `y2` loads `b` when `t` is 1 (a
/// condition that the simulation never draws); `x1` and `x2` load `y0` and `y1` under the same
/// `t`. The pair `x1 == x2` holds only when `y0 == y1` is assumed, and `y0 == y1` is in the
/// other class: a refinement that judges the class `x` with the class `y` free loses it.
fn two_classes() -> (BitIr, BModuleId) {
    module(|ir, m, [clk, rst, en, _x]| {
        let clk2 = ir.add_input(m, "clk2", 0).unwrap();
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let da = ir.and(m, t, a, None).unwrap();
        let db = ir.and(m, t, b, None).unwrap();
        let y0 = dff(ir, m, "y0", reset(clk2, rst, da, None, SetReset::Reset));
        let y1 = dff(ir, m, "y1", reset(clk2, rst, da, None, SetReset::Reset));
        let y2 = dff(ir, m, "y2", reset(clk2, rst, db, None, SetReset::Reset));
        let d1 = ir.and(m, t, y0, None).unwrap();
        let d2 = ir.and(m, t, y1, None).unwrap();
        let x1 = dff(ir, m, "x1", reset(clk, rst, d1, None, SetReset::Reset));
        let x2 = dff(ir, m, "x2", reset(clk, rst, d2, None, SetReset::Reset));
        vec![x1, x2, y2, y0, y1]
    })
}

#[test]
fn a_pair_that_holds_only_under_the_pair_of_another_class_is_merged() {
    // The mutation: each class refined alone, the other free, loses the pair `x1 == x2`
    // (`x` merges nothing, only `y0 == y1` is kept) whatever the seed.
    for seed in [1, 2, 3] {
        let (ir, m) = two_classes();
        let alone = run_seeded(
            ir.clone(),
            ir,
            m,
            (1, false),
            seed,
            Some(ScorrFault::RefinedOneByOne),
        );
        assert_eq!(alone.pass.merged(), 1, "seed {seed}");
    }
    for seed in [1, 2, 3] {
        let (ir, m) = two_classes();
        let r = run_seeded(ir.clone(), ir, m, (1, false), seed, None);
        assert_eq!(
            (r.pass.constants(), r.pass.merged(), r.removed),
            (0, 2, 2),
            "seed {seed}"
        );
        assert_eq!(
            names(&r.s.ir, top_of(&r.s.ir)),
            ["x1", "y0", "y2"],
            "seed {seed}"
        );
    }
}

/// `c0`, `c1` and `c2` load `t & x` (`c0` also `z & w`) under a condition that the simulation never
/// draws; `y` loads `t & s`, and `z` follows `y`. All five never change in the simulation: one
/// constant class. The induction refutes the constants of `c0` to `c2` and `y` in its first round
/// and the group `c0, c1, c2` is the next hypothesis; the pairs `c1 == c0` and `c2 == c0` hold
/// only while `z` is the constant 0, which falls in the round after (`z` follows the free `y`).
fn late_constant() -> (BitIr, BModuleId) {
    module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let s = ir.add_input(m, "s", 0).unwrap();
        let w = ir.add_input(m, "w", 0).unwrap();
        let dy = ir.and(m, t, s, None).unwrap();
        let y = dff(ir, m, "y", reset(clk, rst, dy, None, SetReset::Reset));
        let z = dff(ir, m, "z", reset(clk, rst, y, None, SetReset::Reset));
        let zw = ir.and(m, z, w, None).unwrap();
        let base = ir.and(m, t, x, None).unwrap();
        let d0 = ir.xor(m, base, zw, None).unwrap();
        let c0 = dff(ir, m, "c0", reset(clk, rst, d0, None, SetReset::Reset));
        let c1 = dff(ir, m, "c1", reset(clk, rst, base, None, SetReset::Reset));
        let c2 = dff(ir, m, "c2", reset(clk, rst, base, None, SetReset::Reset));
        vec![c0, c1, c2, y, z]
    })
}

#[test]
fn an_equality_that_a_cut_made_is_asked_again_when_a_register_its_cone_reads_falls() {
    // `c1 == c0` and `c2 == c0` are assumed from the second round and proved while `z` is 0. `z`
    // falls in that round, so both are asked again in the next, are refuted by `z & w`, and what
    // is left is `c1 == c2`. A relation that a cut made is in the lists of the registers its cone
    // reads, not only of those that the cone of its first obligation read.
    for seed in [1, 2, 3] {
        let (ir, m) = late_constant();
        let r = run_seeded(ir.clone(), ir, m, (1, false), seed, None);
        assert_eq!(
            (r.pass.constants(), r.pass.merged(), r.removed),
            (0, 1, 1),
            "seed {seed}"
        );
    }
}

/// `a` loads `t & x & !(g & h)` and `b` loads `t & x`, under conditions that the simulation never
/// draws (`g` and `h` are the ANDs of 20 inputs each). The two differ only where `t & x & g & h` is 1.
fn rare_difference() -> (BitIr, BModuleId) {
    module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let (mut g, mut h) = (x, en);
        for i in 0..20 {
            let u = ir.add_input(m, &format!("u{i}"), 0).unwrap();
            let v = ir.add_input(m, &format!("v{i}"), 0).unwrap();
            g = ir.and(m, g, u, None).unwrap();
            h = ir.and(m, h, v, None).unwrap();
        }
        let gh = ir.and(m, g, h, None).unwrap();
        let base = ir.and(m, t, x, None).unwrap();
        let da = ir.and(m, base, gh.not(), None).unwrap();
        let a = dff(ir, m, "a", reset(clk, rst, da, None, SetReset::Reset));
        let b = dff(ir, m, "b", reset(clk, rst, base, None, SetReset::Reset));
        vec![a, b]
    })
}

#[test]
fn a_pair_that_a_cut_leaves_together_is_asked_in_the_next_round() {
    // No counterexample of the first round tells `a` from `b` in the replay (the draw of `g & h`
    // is as rare there as in the simulation), so the cut leaves them together, `b == a` is a new
    // obligation, and it is asked in the next round and refuted.
    for seed in [1, 2, 3] {
        let (ir, m) = rare_difference();
        let r = run_seeded(ir.clone(), ir, m, (1, false), seed, None);
        assert_eq!((r.pass.constants(), r.pass.merged()), (0, 0), "seed {seed}");
    }
}

#[test]
fn members_that_fail_the_base_against_their_representative_are_not_asked_against_each_other() {
    // `a` loads `x ^ (g & h)`, `b` and `c` load `x`, all with no reset; `g & h` is 1 in no sampled
    // state (20 inputs each), so the three are one class with one base key. `b == a` and `c == a` fail the base;
    // `b == c` would hold, but a second base round for the members that failed together costs
    // the cones of every relation (`spatz.default`: 216 s at 8 threads for nine relations that
    // held), so the members that failed are in no class and `b == c` is not found.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let (mut g, mut h) = (x, en);
        for i in 0..20 {
            let u = ir.add_input(m, &format!("u{i}"), 0).unwrap();
            let v = ir.add_input(m, &format!("v{i}"), 0).unwrap();
            g = ir.and(m, g, u, None).unwrap();
            h = ir.and(m, h, v, None).unwrap();
        }
        let gh = ir.and(m, g, h, None).unwrap();
        let da = ir.xor(m, x, gh, None).unwrap();
        let _ = rst;
        let a = dff(ir, m, "a", plain(clk, da, None));
        let b = dff(ir, m, "b", plain(clk, x, None));
        let c = dff(ir, m, "c", plain(clk, x, None));
        vec![a, b, c]
    });
    let r = run(ir, m);
    assert_eq!((r.pass.constants(), r.pass.merged()), (0, 0));
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["a", "b", "c"]);
}

/// `pairs` pairs of registers on each of two clocks, each pair with an enable of its own that
/// the simulation never draws: two classes of more than 16 members.
fn many_classes(pairs: usize) -> (BitIr, BModuleId) {
    module(|ir, m, [clk, rst, en, x]| {
        let clk2 = ir.add_input(m, "clk2", 0).unwrap();
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let mut outs = Vec::new();
        for i in 0..pairs {
            let s = ir.add_input(m, &format!("s{i}"), 0).unwrap();
            let e = ir.and(m, t, s, None).unwrap();
            for (c, tag) in [(clk, "p"), (clk2, "q")] {
                for half in ["a", "b"] {
                    let name = format!("{tag}{i}{half}");
                    outs.push(dff(
                        ir,
                        m,
                        &name,
                        reset(c, rst, x, Some(e), SetReset::Reset),
                    ));
                }
            }
        }
        outs
    })
}

#[test]
fn classes_of_more_than_one_chunk_give_the_same_result_at_any_thread_count() {
    let got = craft_kernel::determinism_check(|| {
        let (ir, m) = many_classes(12);
        let r = run_seeded(ir.clone(), ir, m, (1, false), 5, None);
        let w = &r.pass.modules[0];
        (
            names(&r.s.ir, top_of(&r.s.ir)),
            r.pass.merged(),
            (w.attempts, w.calls, w.conflicts, w.undecided, w.refuted),
        )
    });
    // Twelve pairs on each of the two clocks; the counters of the module are the same too.
    assert_eq!(got.1, 24);
    assert_eq!(got.2.3, 0);
}

#[test]
fn registers_that_start_at_both_values_are_merged_in_their_classes() {
    // `a0 == a1` start at 0 and load `x` under `t`; `b0 == b1` start at 1 and load `x` under
    // `t` too. All four never change in the simulation: constant candidates of both reference
    // values.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let d = ir.and(m, t, x, None).unwrap();
        let nd = ir.and(m, t, x.not(), None).unwrap();
        let a0 = dff(ir, m, "a0", reset(clk, rst, d, None, SetReset::Reset));
        let a1 = dff(ir, m, "a1", reset(clk, rst, d, None, SetReset::Reset));
        let b0 = dff(ir, m, "b0", reset(clk, rst, nd.not(), None, SetReset::Set));
        let b1 = dff(ir, m, "b1", reset(clk, rst, nd.not(), None, SetReset::Set));
        vec![a0, a1, b0, b1]
    });
    let r = run(ir, m);
    assert_eq!((r.pass.constants(), r.pass.merged(), r.removed), (0, 2, 2));
}

#[test]
fn registers_that_fail_the_base_as_constants_leave_their_class_and_are_refined_apart() {
    // `n1` and `n2` have no reset: they never change in the simulation, but their start is free,
    // so no constant holds at the reference point (the base) and they leave the constant class.
    // They do not equal each other either (two free starts), `a == b` does.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let d = ir.and(m, t, x, None).unwrap();
        let a = dff(ir, m, "a", reset(clk, rst, d, None, SetReset::Reset));
        let b = dff(ir, m, "b", reset(clk, rst, d, None, SetReset::Reset));
        let n1 = dff(ir, m, "n1", plain(clk, x, Some(t)));
        let n2 = dff(ir, m, "n2", plain(clk, x, Some(t)));
        vec![a, b, n1, n2]
    });
    let r = run(ir, m);
    assert_eq!((r.pass.constants(), r.pass.merged()), (0, 1));
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["a", "n1", "n2"]);
    assert_eq!(r.pass.modules[0].attempts, 1);
    assert_eq!(r.pass.modules[0].undecided, 0);
}

#[test]
fn a_budget_of_no_conflicts_applies_nothing_wrong() {
    // With no conflict to spend, no call is decided anywhere: the result is a subset of the
    // proved one and claims no constant.
    let (ir, m) = rare_loads();
    let none = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let r = run_opts(ir.clone(), ir, m, (1, false), none, None);
    assert_eq!((r.pass.merged(), r.pass.constants(), r.removed), (0, 0, 0));
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["a", "b", "c"]);
}

#[test]
fn a_refuted_member_that_no_counterexample_tells_from_its_class_is_an_internal_error() {
    // The mutation of the replay: nothing a counterexample fixes reaches the next states, so `c`,
    // which the induction refuted, looks equal to `a`: the cut cannot separate it and the pass
    // stops with `SYN1124`, whatever the seed. Without the fault nothing is left open.
    for seed in [1, 2, 3] {
        let (ir, m) = rare_loads();
        let blind = try_run_opts(
            ir.clone(),
            ir,
            m,
            (1, false),
            CheckOpts { seed, ..opts() },
            Some(ScorrFault::BlindReplay),
        );
        let d = blind.err().expect("the blind replay must fail");
        assert_eq!(d.code().as_str(), "SYN1124", "seed {seed}: {}", d.message);
    }
    let (ir, m) = rare_loads();
    let fine = run_seeded(ir.clone(), ir, m, (1, false), 1, None);
    assert_eq!(fine.pass.modules[0].undecided, 0);
    assert_eq!(fine.pass.merged(), 1);
}

#[test]
fn a_cut_that_gives_a_register_without_a_relation_one_is_an_internal_error() {
    // The mutation of the cut: the second member of a group is its representative, so the
    // register that was the representative of `c0, c1, c2` (no relation) gets one when the third
    // round cuts the group: `SYN1125`. Without the fault the pair `c1 == c2` is merged.
    let (ir, m) = late_constant();
    let d = try_run_opts(
        ir.clone(),
        ir,
        m,
        (1, false),
        opts(),
        Some(ScorrFault::SecondIsFirst),
    )
    .err()
    .expect("the cut must be refused");
    assert_eq!(d.code().as_str(), "SYN1125", "{}", d.message);
    let (ir, m) = late_constant();
    let r = run_seeded(ir.clone(), ir, m, (1, false), 1, None);
    assert_eq!(r.pass.merged(), 1);
}

#[test]
fn a_budget_of_no_conflicts_counts_every_open_obligation_once() {
    // `a`, `b` and `c` are constant candidates and no call is decided: each is dropped once, and
    // counted once, by the induction (the refinement counts nothing of its own).
    let (ir, m) = rare_loads();
    let none = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let r = run_opts(ir.clone(), ir, m, (1, false), none, None);
    assert_eq!(r.pass.modules[0].undecided, 3);
}

/// Registers `r0` to `r69`: `r0` loads `t & x` and each other register loads the one before, all
/// from a reset value of 0, under a condition that the simulation never draws. All are constant
/// candidates, and the constant of `r(k)` is refuted in the round `k + 1`: more rounds than the
/// cap of one fixed point.
fn long_chain() -> (BitIr, BModuleId) {
    module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let mut d = ir.and(m, t, x, None).unwrap();
        let mut outs = Vec::new();
        for i in 0..70 {
            let r = dff(
                ir,
                m,
                &format!("r{i}"),
                reset(clk, rst, d, None, SetReset::Reset),
            );
            outs.push(r);
            d = r;
        }
        outs
    })
}

#[test]
fn a_chain_of_refuted_constants_longer_than_the_round_cap_is_finished_by_the_next_fixed_point() {
    // The first fixed point stops at the cap with what depends on its drops dropped; the
    // groups are the hypothesis of the next, which refutes the rest. No constant and no merge
    // is claimed (each register holds the value of the one before), and the drops of the cap
    // are counted.
    for seed in [1, 2] {
        let (ir, m) = long_chain();
        let r = run_seeded(ir.clone(), ir, m, (1, false), seed, None);
        let w = &r.pass.modules[0];
        assert_eq!((r.pass.constants(), r.pass.merged()), (0, 0), "seed {seed}");
        assert!(w.attempts >= 2, "seed {seed}: {} attempts", w.attempts);
        assert!(w.undecided >= 1, "seed {seed}: the cap drops are counted");
    }
}

#[test]
fn the_guard_of_the_attempts_keeps_only_what_the_base_verified_and_proves_it_again() {
    // The loop stops after the first fixed point, which the cap leaves unfinished: what is left
    // is the proved set again with the relations that the cuts made dropped. The self-check of
    // the runner proves it on the input, so a relation that is not closed is an error.
    let (ir, m) = long_chain();
    let r = run_seeded(
        ir.clone(),
        ir,
        m,
        (1, false),
        1,
        Some(ScorrFault::OneAttempt),
    );
    assert_eq!(r.pass.modules[0].attempts, 1);
    assert_eq!((r.pass.constants(), r.pass.merged()), (0, 0));
}

#[test]
fn registers_that_the_base_refutes_are_in_no_class() {
    // `n1` to `n4` have no reset and never change in the simulation: their start is free, so no
    // relation among them holds at the reference point. The base refutes them as constants and
    // they are in no class: none is merged or constant. `a == b` holds.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let d = ir.and(m, t, x, None).unwrap();
        let a = dff(ir, m, "a", reset(clk, rst, d, None, SetReset::Reset));
        let b = dff(ir, m, "b", reset(clk, rst, d, None, SetReset::Reset));
        let mut outs = vec![a, b];
        for i in 1..=4 {
            outs.push(dff(ir, m, &format!("n{i}"), plain(clk, x, Some(t))));
        }
        outs
    });
    let r = run(ir, m);
    assert_eq!((r.pass.constants(), r.pass.merged()), (0, 1));
    assert_eq!(
        names(&r.s.ir, top_of(&r.s.ir)),
        ["a", "n1", "n2", "n3", "n4"]
    );
}

#[test]
fn members_whose_cones_hold_an_asynchronous_control_and_a_cut_flop_are_refined_exactly() {
    // The next states of `p0`, `p1` and `p2` read `h`, a flop with an asynchronous reset, and
    // `c`, a flop that clears itself (cut). They load under an enable that the simulation never
    // draws, so they are a refuted constant class and are refined by the replay: the model of
    // their cones has the control of `h` and the free value of `c`. `p0 == p1` holds, `p2`
    // differs (it does not read `c`); nothing is left open.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let mut t = en;
        for i in 0..38 {
            let w = ir.add_input(m, &format!("w{i}"), 0).unwrap();
            t = ir.and(m, t, w, None).unwrap();
        }
        let h = dff(ir, m, "h", reset(clk, rst, x, None, SetReset::Reset));
        let ph = ir.and(m, Lit::TRUE, Lit::TRUE, None).unwrap();
        let c = dff(
            ir,
            m,
            "c",
            DffSpec {
                clk,
                d: x,
                en: None,
                async_ctrl: Some((ph, SetReset::Reset)),
                sync_ctrl: None,
            },
        );
        let clr = ir.and(m, c, x, None).unwrap();
        ir.resolve_placeholders(&[(ph.node(), clr)]).unwrap();
        let hc = ir.xor(m, h, c, None).unwrap();
        let d01 = ir.xor(m, x, hc, None).unwrap();
        let d2 = ir.xor(m, x, h, None).unwrap();
        let p0 = dff(ir, m, "p0", reset(clk, rst, d01, Some(t), SetReset::Reset));
        let p1 = dff(ir, m, "p1", reset(clk, rst, d01, Some(t), SetReset::Reset));
        let p2 = dff(ir, m, "p2", reset(clk, rst, d2, Some(t), SetReset::Reset));
        vec![p0, p1, p2, h, c]
    });
    let r = run(ir, m);
    assert_eq!(r.pass.modules[0].undecided, 0);
    assert_eq!(r.pass.modules[0].async_loops, 1);
    assert_eq!(r.pass.merged(), 1);
    assert_eq!(names(&r.s.ir, top_of(&r.s.ir)), ["c", "h", "p0", "p2"]);
}

// ---- the folds of the circuit builder, seen through the induction -------------------------------

#[test]
fn a_register_loading_an_and_with_a_true_input_is_merged_with_the_one_loading_the_other_input() {
    // `x & 1` is `x`: the encoding of the cone folds the constant input.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let a = dff(ir, m, "a", reset(clk, rst, x, Some(en), SetReset::Reset));
        let d = ir.and(m, x, Lit::TRUE, None).unwrap();
        let b = dff(ir, m, "b", reset(clk, rst, d, Some(en), SetReset::Reset));
        let y = ir.xor(m, a, b, None).unwrap();
        vec![y]
    });
    let r = run(ir.clone(), m);
    assert_eq!((r.pass.constants(), r.pass.merged(), r.removed), (0, 1, 1));
    assert!(same_behaviour_from(0, (&ir, m), (&r.s.ir, top_of(&r.s.ir))));
}

#[test]
fn a_register_loading_an_xor_with_a_complemented_input_is_opposite_to_the_one_loading_the_xor() {
    // `a` loads `x ^ en`, `b` loads `!x ^ en`, which is `!(x ^ en)`: the encoding of the
    // second gate keeps the polarity of its input.
    let (ir, m) = module(|ir, m, [clk, rst, en, x]| {
        let d1 = ir.xor(m, x, en, None).unwrap();
        let a = dff(ir, m, "a", reset(clk, rst, d1, None, SetReset::Reset));
        let d2 = ir.xor(m, x, en, None).unwrap();
        let [f0, _] = ir.fanins(d2.node());
        let at = usize::from(f0 != x);
        ir.set_fanin(d2.node(), at, x.not()).unwrap();
        let b = dff(ir, m, "b", reset(clk, rst, d2, None, SetReset::Set));
        let y = ir.and(m, a, b, None).unwrap();
        vec![y]
    });
    let r = run(ir.clone(), m);
    assert_eq!((r.pass.constants(), r.pass.merged(), r.removed), (0, 1, 1));
}
