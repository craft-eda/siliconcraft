//! `synth.check` with `equiv.resets` (#305, J5): registers that the netlist lacks and that hold
//! their reset value are proved to and left out of the golden side.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "tests; the fixtures are long designs"
)]

use sc_api::diag::Diagnostic;
use sc_bit::BitIr;
use sc_db::{Db, DpRegionTable};
use sc_kernel::Job;
use sc_pass::run_pass;
use sc_synth::codes::SYN0530;
use sc_synth::map::units::UNIT_COST;
use sc_synth::{
    BitRefinement, BitSubject, Checked, DatapathKnobs, HoldConstants, HoldInputs, LowerOpts,
    MapOpts, RemoveUnread, check_golden_hooked, lower, map_design, propagate_port_constants,
};
use sc_word::{Bits, OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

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

/// The netlist of `synth.lower`, `synth.remove_unread` with the hold constants and `synth.map`.
fn mapped_hold(ir: &WordIr) -> Db {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    propagate_port_constants(&mut l.bit, &[], &[]).unwrap();
    let mut s = BitSubject {
        ir: l.bit,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut env = sc_kernel::Env::default();
    for d in <sc_synth::SynthKnobs as sc_api::knob::Knobs>::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "hold".into();
    let (mut pass, refinement) = HoldConstants::proving(inputs(), opts(200_000));
    run_pass(&mut env, &mut pass, &mut s, &refinement).unwrap_or_else(|d| panic!("{d:#?}"));
    run_pass(
        &mut env,
        &mut RemoveUnread::default(),
        &mut s,
        &BitRefinement,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    map_bit(&s.ir)
}

/// The netlist of the Word IR as it is.
fn mapped_plain(ir: &WordIr) -> Db {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    propagate_port_constants(&mut l.bit, &[], &[]).unwrap();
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
        DatapathKnobs::default(),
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
    let first = sc_kernel::pool(1).unwrap().install(run);
    assert_eq!(sc_kernel::pool(8).unwrap().install(run), first);
}
