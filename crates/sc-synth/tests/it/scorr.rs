//! The register correspondence (`synth.scorr`): constants and equal or opposite registers
//! found by simulation and proved by induction.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use sc_bit::{BModuleId, BitIr, DffSpec, Lit, SetReset};
use sc_check::CheckOpts;
use sc_db::DpRegionTable;
use sc_kernel::Env;
use sc_pass::run_pass;
use sc_sat::Budget;
use sc_synth::inline::inline_flat;
use sc_synth::{BitRefinement, BitSubject, Dce, GoldBase, HoldInputs, Scorr};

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
    let occ = flat.then(|| sc_synth::Placement::Flat(sc_synth::Occurrences::new()));
    let gold = std::sync::Arc::new(GoldBase::new(gold, &inputs(steps), &[], occ).unwrap());
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![top],
        kept: vec![],
    };
    let (mut pass, refinement) = Scorr::new(opts(), gold, flat);
    run_pass(&mut env(), &mut pass, &mut s, &refinement).unwrap();
    let mut rm = Dce::default();
    run_pass(&mut env(), &mut rm, &mut s, &BitRefinement).unwrap();
    Run {
        s,
        pass,
        removed: rm.registers(),
    }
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
    let got = sc_kernel::determinism_check(|| {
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
    let (flat, _) = inline_flat(&ir, top, &[]).unwrap();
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
    assert_eq!(def.default, sc_api::knob::KnobValue::Bool(true));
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
        // `rare = 1` CEXes and `split_by_cex` separates them without O(K^2) retries.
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
