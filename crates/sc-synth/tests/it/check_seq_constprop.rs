//! `synth.check` with `equiv.resets` (#305, J5): registers that the netlist lacks and that hold
//! their reset value are proved to and left out of the golden side.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "tests; the fixtures are long designs"
)]

use craft_api::diag::Diagnostic;
use craft_bit::BitIr;
use craft_db::{Db, DpRegionTable};
use craft_kernel::Job;
use craft_pass::run_pass;
use craft_word::{Bits, OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};
use sc_synth::codes::SYN0530;
use sc_synth::map::units::UNIT_COST;
use sc_synth::{
    BitRefinement, BitSubject, Checked, Dce, HoldInputs, LowerOpts, MapOpts, SeqConstprop,
    check_golden_hooked, lower, map_design, propagate_port_constants,
};

use crate::check::opts;
use crate::common::fixture::{libs, match_lib, new_db};

/// How the register `h` is built: `h <= h & a`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum H {
    /// Asynchronous reset to 0 by the port `rst`: holds 0.
    Holds,
    /// Asynchronous reset to 1: does not hold.
    ResetOne,
    /// No reset: does not hold.
    NoReset,
    /// Asynchronous reset to 0 by `rst & a`, not a port: not claimed.
    Internal,
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
        .unwrap();
    value(ir, op)
}

fn konst(ir: &mut WordIr, m: WModuleId, v: u64) -> ValueId {
    let bits = Bits::from_u64(1, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    value(ir, op)
}

fn gate(ir: &mut WordIr, m: WModuleId, kind: OpKind, a: ValueId, b: ValueId) -> ValueId {
    let op = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind,
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    value(ir, op)
}

/// The body of the module `m` with inputs `clk`, `rst`, `a`: the register `h` (when `h`), the
/// register `q <= a ^ h` (`a ^ q_const` without `h`) reset to 0 by `rst`; returns `q`.
fn body(
    ir: &mut WordIr,
    m: WModuleId,
    (clk, rst, a): (ValueId, ValueId, ValueId),
    h: Option<H>,
    q_const: u64,
) -> ValueId {
    let zero = konst(ir, m, 0);
    let hv = h.map(|kind| {
        let reset = |ir: &mut WordIr| match kind {
            H::Holds => Some(Reset {
                kind: ResetKind::Async,
                signal: rst,
                value: zero,
            }),
            H::ResetOne => {
                let one = konst(ir, m, 1);
                Some(Reset {
                    kind: ResetKind::Async,
                    signal: rst,
                    value: one,
                })
            }
            H::NoReset => None,
            H::Internal => {
                let s = gate(ir, m, OpKind::And, rst, a);
                Some(Reset {
                    kind: ResetKind::Async,
                    signal: s,
                    value: zero,
                })
            }
        };
        let r = reset(ir);
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name: "h",
                    clk,
                    d: a,
                    en: None,
                    reset: r,
                },
                None,
                None,
            )
            .unwrap();
        let hv = value(ir, op);
        let d = gate(ir, m, OpKind::And, hv, a);
        let r = reset(ir);
        ir.set_reg_controls(op, d, None, r).unwrap();
        hv
    });
    let other = hv.unwrap_or_else(|| konst(ir, m, q_const));
    let d = gate(ir, m, OpKind::Xor, a, other);
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q",
                clk,
                d,
                en: None,
                reset: Some(Reset {
                    kind: ResetKind::Async,
                    signal: rst,
                    value: zero,
                }),
            },
            None,
            None,
        )
        .unwrap();
    value(ir, op)
}

/// `top(clk, rst, a) -> o`, flat or with the body in a `leaf` that `top` instantiates as `u`.
fn hold_ir(h: Option<H>, q_const: u64, hier: bool) -> WordIr {
    let mut ir = WordIr::new();
    let o = if hier {
        let leaf = ir.add_module("leaf").unwrap();
        let ins = (
            input(&mut ir, leaf, "clk"),
            input(&mut ir, leaf, "rst"),
            input(&mut ir, leaf, "a"),
        );
        let q = body(&mut ir, leaf, ins, h, q_const);
        ir.add_op(
            leaf,
            OpSpec::Output {
                name: "y",
                value: q,
            },
            None,
            None,
        )
        .unwrap();
        let top = ir.add_module("top").unwrap();
        let args = [
            input(&mut ir, top, "clk"),
            input(&mut ir, top, "rst"),
            input(&mut ir, top, "a"),
        ];
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name: "u",
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        (top, ValueId::new(ir.op_results(u).start))
    } else {
        let top = ir.add_module("top").unwrap();
        let ins = (
            input(&mut ir, top, "clk"),
            input(&mut ir, top, "rst"),
            input(&mut ir, top, "a"),
        );
        (top, body(&mut ir, top, ins, h, q_const))
    };
    ir.add_op(
        o.0,
        OpSpec::Output {
            name: "o",
            value: o.1,
        },
        None,
        None,
    )
    .unwrap();
    ir
}

fn inputs() -> HoldInputs {
    HoldInputs {
        resets: vec![("rst".to_owned(), true)],
        clock: Some("clk".to_owned()),
        ..HoldInputs::default()
    }
}

fn map_bit(bit: &BitIr) -> Db {
    let mut db = new_db();
    let mut t = db.begin();
    map_design(bit, match_lib(), libs(), &MapOpts::default(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

/// The netlist of the stage `lower`, the stage `dce` with the hold constants and the stage `map`.
fn mapped_hold(ir: &WordIr) -> Db {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    propagate_port_constants(&mut l.bit, sc_synth::Fixed::tops(&[])).unwrap();
    let mut s = BitSubject {
        ir: l.bit,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut env = craft_kernel::Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "hold".into();
    let (mut pass, refinement) = SeqConstprop::proving(inputs(), opts(200_000));
    run_pass(&mut env, &mut pass, &mut s, &refinement).unwrap_or_else(|d| panic!("{d:#?}"));
    run_pass(&mut env, &mut Dce::default(), &mut s, &BitRefinement)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    map_bit(&s.ir)
}

/// The netlist of the Word IR as it is.
fn mapped_plain(ir: &WordIr) -> Db {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    propagate_port_constants(&mut l.bit, sc_synth::Fixed::tops(&[])).unwrap();
    map_bit(&l.bit)
}

fn check(
    golden: &WordIr,
    db: &Db,
    hold: Option<&HoldInputs>,
    extra: &[(String, String, bool)],
) -> Result<Checked, Vec<Diagnostic>> {
    let snap = db.snapshot();
    check_golden_hooked(
        &golden.golden(),
        &snap.design,
        (libs(), match_lib()),
        &LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default()),
        None,
        (&opts(200_000), UNIT_COST, hold, extra),
        &Job::default(),
        &|_, _| {},
    )
}

fn codes(errs: &[Diagnostic]) -> Vec<String> {
    errs.iter().map(|d| d.code().as_str().to_owned()).collect()
}

#[test]
fn a_netlist_without_a_register_that_holds_passes_with_the_resets() {
    let ir = hold_ir(Some(H::Holds), 0, false);
    let db = mapped_hold(&ir);
    // Without J5 (no resets given) the register is a missing partner.
    let errs = check(&ir, &db, None, &[]).unwrap_err();
    assert_eq!(codes(&errs), ["SYN0530"], "{errs:?}");
    assert_eq!(
        errs[0].message,
        "synth.check: module top: register `h` of the Word IR has no partner in the netlist"
    );
    let c = check(&ir, &db, Some(&inputs()), &[]).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.held, c.unread), (1, 1, 1));
    assert_eq!(c.notes.len(), 1, "{:?}", c.notes);
    assert_eq!(c.notes[0].code().as_str(), "SYN0536");
    assert_eq!(
        c.notes[0].message,
        format!(
            "module top: 1 registers that the netlist lacks were proved to hold their reset value, in {} Houdini rounds",
            c.hold_rounds
        )
    );
    assert_eq!(c.notes[0].payload["module"], "top");
    assert_eq!(c.notes[0].payload["registers"], 1);
}

#[test]
fn a_register_across_a_module_boundary_is_proved_too() {
    let ir = hold_ir(Some(H::Holds), 0, true);
    let db = mapped_hold(&ir);
    let errs = check(&ir, &db, None, &[]).unwrap_err();
    assert!(errs.iter().all(|e| *e.code() == SYN0530), "{errs:?}");
    let c = check(&ir, &db, Some(&inputs()), &[]).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.held), (1, 1));
    assert_eq!(c.notes[0].payload["module"], "leaf");
}

#[test]
fn a_register_that_does_not_hold_stays_syn0530() {
    for h in [H::ResetOne, H::NoReset, H::Internal] {
        for hier in [false, true] {
            let golden = hold_ir(Some(h), 0, hier);
            // The netlist of a flow that wrongly dropped `h` for the constant 0.
            let db = mapped_plain(&hold_ir(None, 0, hier));
            let errs = check(&golden, &db, Some(&inputs()), &[]).unwrap_err();
            let module = if hier { "leaf" } else { "top" };
            assert!(
                errs.iter().any(|e| *e.code() == SYN0530
                    && e.message
                        == format!(
                            "synth.check: module {module}: register `h` of the Word IR has no partner in the netlist"
                        )),
                "{h:?} {hier}: {errs:?}"
            );
        }
    }
}

#[test]
fn a_netlist_that_differs_is_rejected_even_when_the_register_holds() {
    // `h` holds 0, but the netlist computes `q <= a ^ 1`.
    let golden = hold_ir(Some(H::Holds), 0, false);
    let db = mapped_plain(&hold_ir(None, 1, false));
    let errs = check(&golden, &db, Some(&inputs()), &[]).unwrap_err();
    assert!(
        errs.iter().any(|e| e.code().as_str() == "CHK0001"),
        "{errs:?}"
    );
}

#[test]
fn the_base_keeps_a_register_without_a_reset_out_of_the_claims() {
    // A claim of 0 on a register that resets to 1 and one on a register without a reset are
    // refused by the base of the hint: SYN0530 stays, and the prover never sees them.
    for (h, v) in [
        (H::ResetOne, false),
        (H::NoReset, false),
        (H::NoReset, true),
    ] {
        let golden = hold_ir(Some(h), 0, false);
        let db = mapped_plain(&hold_ir(None, 0, false));
        let extra = [("top".to_owned(), "h".to_owned(), v)];
        let errs = check(&golden, &db, Some(&inputs()), &extra).unwrap_err();
        assert!(
            !codes(&errs).contains(&"SYN0912".to_owned()),
            "{h:?} {errs:?}"
        );
        assert!(
            codes(&errs).contains(&SYN0530.as_str().to_owned()),
            "{errs:?}"
        );
    }
}

#[test]
fn the_result_does_not_depend_on_the_thread_count() {
    let ir = hold_ir(Some(H::Holds), 0, true);
    let db = mapped_hold(&ir);
    let run = || {
        let c = check(&ir, &db, Some(&inputs()), &[]).unwrap_or_else(|d| panic!("{d:#?}"));
        (
            c.registers,
            c.held,
            c.unread,
            c.hold_rounds,
            c.outputs,
            c.notes
                .iter()
                .map(|d| d.message.clone())
                .collect::<Vec<_>>(),
        )
    };
    let first = craft_kernel::pool(1).unwrap().install(run);
    assert_eq!(craft_kernel::pool(8).unwrap().install(run), first);
}

/// `top(clk, rst, e, a) -> o`: `h` (async reset 0 by `rst`) loads `!e` when `e`, so it never
/// leaves 0, but only the correlation of the enable and the data shows it.
fn enable_complement_ir() -> WordIr {
    let mut ir = WordIr::new();
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk");
    let rst = input(&mut ir, top, "rst");
    let e = input(&mut ir, top, "e");
    let a = input(&mut ir, top, "a");
    let zero = konst(&mut ir, top, 0);
    let one = konst(&mut ir, top, 1);
    let reset = || {
        Some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value: zero,
        })
    };
    let r = reset();
    let op = ir
        .add_op(
            top,
            OpSpec::Reg {
                name: "h",
                clk,
                d: a,
                en: Some(e),
                reset: r,
            },
            None,
            None,
        )
        .unwrap();
    let h = value(&ir, op);
    let ne = gate(&mut ir, top, OpKind::Xor, e, one);
    let r = reset();
    ir.set_reg_controls(op, ne, Some(e), r).unwrap();
    let d = gate(&mut ir, top, OpKind::Xor, a, h);
    let qr = reset();
    let q = ir
        .add_op(
            top,
            OpSpec::Reg {
                name: "q",
                clk,
                d,
                en: None,
                reset: qr,
            },
            None,
            None,
        )
        .unwrap();
    let q = value(&ir, q);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "o",
            value: q,
        },
        None,
        None,
    )
    .unwrap();
    ir
}

/// The netlist side as the flow makes it: the stage `lower`, `legalize_dff` for a library that
/// has no flop with an enable and an asynchronous reset, the hold constants and the map.
fn mapped_legalized(ir: &WordIr) -> Db {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    propagate_port_constants(&mut l.bit, sc_synth::Fixed::tops(&[])).unwrap();
    let bit = crate::legalize_dff::legalized(l.bit, sc_synth::carriers(match_lib()));
    let mut s = BitSubject {
        ir: bit,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut env = craft_kernel::Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "hold".into();
    let (mut pass, refinement) = SeqConstprop::proving(inputs(), opts(200_000));
    run_pass(&mut env, &mut pass, &mut s, &refinement).unwrap_or_else(|d| panic!("{d:#?}"));
    run_pass(&mut env, &mut Dce::default(), &mut s, &BitRefinement)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    map_bit(&s.ir)
}

/// The golden side keeps the enable on the flop; the netlist side folded it into the data and
/// found the register constant. The golden rounds read the next state as gates too, so they find
/// it. Mutation: the rounds read the pins only (`EnableRead::Pins`).
#[test]
fn a_register_whose_data_is_the_complement_of_its_enable_is_a_candidate_on_the_golden_side() {
    use sc_synth::seq_constprop::fixpoint::hooks::{EnableRead, arm};
    let ir = enable_complement_ir();
    let db = mapped_legalized(&ir);
    let c = check(&ir, &db, Some(&inputs()), &[]).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.held, 1);
    let _fault = arm(EnableRead::Pins);
    let errs = check(&ir, &db, Some(&inputs()), &[]).unwrap_err();
    assert_eq!(codes(&errs), ["SYN0530"], "{errs:?}");
}

/// `always_ff @(posedge clk or posedge rst) if (rst) h <= 1; else if (e) h <= 1;` with the
/// enable kept on the flop (gating on): `h` holds 1 whatever `e` is, which the multiplexer sees
/// and the gates do not (`e` unknown, data and hold both 1). Mutation: the rounds read the gates
/// only (`EnableRead::Gates`).
#[test]
fn a_register_that_holds_one_under_an_enable_is_a_candidate_on_the_golden_side() {
    use sc_synth::seq_constprop::fixpoint::hooks::{EnableRead, arm};
    let mut ir = WordIr::new();
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk");
    let rst = input(&mut ir, top, "rst");
    let e = input(&mut ir, top, "e");
    let a = input(&mut ir, top, "a");
    let one = konst(&mut ir, top, 1);
    let reset = Reset {
        kind: ResetKind::Async,
        signal: rst,
        value: one,
    };
    let op = ir
        .add_op(
            top,
            OpSpec::Reg {
                name: "h",
                clk,
                d: one,
                en: Some(e),
                reset: Some(reset),
            },
            None,
            None,
        )
        .unwrap();
    let h = value(&ir, op);
    let d = gate(&mut ir, top, OpKind::Xor, a, h);
    let zero = konst(&mut ir, top, 0);
    let q = ir
        .add_op(
            top,
            OpSpec::Reg {
                name: "q",
                clk,
                d,
                en: None,
                reset: Some(Reset {
                    kind: ResetKind::Async,
                    signal: rst,
                    value: zero,
                }),
            },
            None,
            None,
        )
        .unwrap();
    let q = value(&ir, q);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "o",
            value: q,
        },
        None,
        None,
    )
    .unwrap();
    // The netlist keeps the enable: the stage `lower` and the hold constants, no folding.
    let db = mapped_hold(&ir);
    let c = check(&ir, &db, Some(&inputs()), &[]).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.held, 1);
    let _fault = arm(EnableRead::Gates);
    let errs = check(&ir, &db, Some(&inputs()), &[]).unwrap_err();
    assert_eq!(codes(&errs), ["SYN0530"], "{errs:?}");
}
