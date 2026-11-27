//! The Word IR self-check: a pass that breaks refinement, drops care, changes state or leaves
//! the pairing fails the runner; a pass that only fixes don't-care bits passes it.

#![allow(clippy::unwrap_used, reason = "tests")]

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_db::DpRegionTable;
use sc_kernel::Env;
use sc_pass::{Check, CheckKind, IrKind, OutputBy, Pass, PassMeta, Subject, run_pass};
use sc_synth::codes::{SYN0002, SYN0003, SYN0004};
use sc_synth::{SynthKnobs, WordRefinement, WordSubject};
use sc_word::{Bits, OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr};

const TOP: &str = "top";

struct Design {
    s: WordSubject,
    m: WModuleId,
}

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn find(ir: &WordIr, m: WModuleId, kind: OpKind) -> OpId {
    *ir.ops_of(m)
        .iter()
        .find(|o| ir.op_kind(**o) == kind)
        .unwrap()
}

/// Adds an op and gives its first result.
fn put(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    val(ir, op)
}

/// `top`: inputs a and b of 8 bits and a clock; y = a & b; q = reg(clk, a). Outputs y and q.
fn design() -> Design {
    let mut ir = WordIr::new();
    let m = ir.add_module(TOP).unwrap();
    let a = put(
        &mut ir,
        m,
        OpSpec::Input {
            name: "a",
            width: 8,
        },
    );
    let b = put(
        &mut ir,
        m,
        OpSpec::Input {
            name: "b",
            width: 8,
        },
    );
    let clk = put(
        &mut ir,
        m,
        OpSpec::Input {
            name: "clk",
            width: 1,
        },
    );
    let and = put(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::And,
            args: &[a, b],
        },
    );
    let q = put(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "q[7:0]",
            clk,
            d: a,
            en: None,
            reset: None,
        },
    );
    put(
        &mut ir,
        m,
        OpSpec::Output {
            name: "y",
            value: and,
        },
    );
    put(
        &mut ir,
        m,
        OpSpec::Output {
            name: "q",
            value: q,
        },
    );
    Design {
        s: WordSubject {
            ir,
            regions: DpRegionTable::default(),
            onehot_conflicts: 1000,
        },
        m,
    }
}

struct Edit<F>(F);

impl<F: FnMut(&mut WordIr)> Pass<WordSubject> for Edit<F> {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("edit", "a test pass", IrKind::Word).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }

    fn run(&mut self, s: &mut WordSubject, _: &mut Env) -> Result<(), Diagnostic> {
        (self.0)(&mut s.ir);
        Ok(())
    }
}

fn env() -> Env {
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "word".into();
    env.seed = 1;
    env
}

fn run(d: &mut Design, f: impl FnMut(&mut WordIr)) -> Result<(), Diagnostic> {
    run_pass(&mut env(), &mut Edit(f), &mut d.s, &WordRefinement).map(|_| ())
}

/// Replaces the `and` by an op of `kind` on the same operands.
fn swap_and(kind: OpKind, m: WModuleId) -> impl FnMut(&mut WordIr) {
    move |ir| {
        let and = find(ir, m, OpKind::And);
        let args = ir.op_args(and);
        let new = ir
            .add_op(m, OpSpec::Nary { kind, args: &args }, None, None)
            .unwrap();
        ir.replace_uses(val(ir, and), val(ir, new)).unwrap();
        ir.kill_op(and).unwrap();
    }
}

#[test]
fn a_pass_that_changes_nothing_passes() {
    let mut d = design();
    let before = d.s.clone();
    let mut e = env();
    let r = run_pass(
        &mut e,
        &mut Edit(|_: &mut WordIr| {}),
        &mut d.s,
        &WordRefinement,
    )
    .unwrap();
    assert_eq!(r.patterns, 64);
    assert!(d.s.ir.content_eq(&before.ir));
    let metrics: Vec<_> = e
        .events
        .take_sorted()
        .1
        .into_iter()
        .map(|m| (m.name, m.value))
        .collect();
    assert!(
        metrics.contains(&("synth.edit.ops_before".into(), 7.0)),
        "{metrics:?}"
    );
    assert!(metrics.contains(&("synth.edit.state_ops_after".into(), 1.0)));
}

#[test]
fn a_rewrite_that_keeps_the_function_passes() {
    // a & b == b & a
    let mut d = design();
    let m = d.m;
    run(&mut d, |ir| {
        let and = find(ir, m, OpKind::And);
        let mut args = ir.op_args(and);
        args.reverse();
        let new = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::And,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        ir.replace_uses(val(ir, and), val(ir, new)).unwrap();
        ir.kill_op(and).unwrap();
    })
    .unwrap();
}

#[test]
fn and_turned_into_or_breaks_refinement() {
    let mut d = design();
    let before = d.s.clone();
    let m = d.m;
    let err = run(&mut d, swap_and(OpKind::Or, m)).unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
    assert!(err.message.contains("output y of top"), "{}", err.message);
    assert_eq!(err.payload["unit"], TOP);
    assert_eq!(err.payload["what"], "output y");
    assert!(err.payload["pattern"].as_u64().unwrap() >= 2);
    // The subject is as it was.
    assert!(d.s.ir.content_eq(&before.ir));
}

#[test]
fn a_mismatch_names_the_values_it_saw() {
    let mut d = design();
    let m = d.m;
    // y = 0 for every input: the zeros pattern agrees, the other patterns do not.
    let err = run(&mut d, |ir| {
        let and = find(ir, m, OpKind::And);
        let w = Bits::zero(8);
        let zero = ir.add_op(m, OpSpec::Const(&w), None, None).unwrap();
        ir.replace_uses(val(ir, and), val(ir, zero)).unwrap();
        ir.kill_op(and).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.payload["after"], "0x00");
    assert_ne!(err.payload["before"], "0x00");
}

#[test]
fn dropping_a_care_bit_breaks_refinement() {
    let mut d = design();
    let m = d.m;
    let err = run(&mut d, |ir| {
        let and = find(ir, m, OpKind::And);
        let dc = ir
            .add_op(m, OpSpec::DontCare { width: 8 }, None, None)
            .unwrap();
        ir.replace_uses(val(ir, and), val(ir, dc)).unwrap();
        ir.kill_op(and).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
    // Pattern 0 already shows it: the value before cares about every bit.
    assert_eq!(err.payload["pattern"], 0);
    assert!(
        err.payload["after"]
            .as_str()
            .unwrap()
            .contains("with care 0x00")
    );
}

#[test]
fn fixing_a_dont_care_bit_is_a_refinement() {
    // Before: y = dontcare. After: y = 5.
    let mut ir = WordIr::new();
    let m = ir.add_module(TOP).unwrap();
    let dc = ir
        .add_op(m, OpSpec::DontCare { width: 8 }, None, None)
        .unwrap();
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: val(&ir, dc),
        },
        None,
        None,
    )
    .unwrap();
    let mut s = WordSubject {
        ir,
        regions: DpRegionTable::default(),
        onehot_conflicts: 1000,
    };
    run_pass(
        &mut env(),
        &mut Edit(|ir: &mut WordIr| {
            let five = Bits::from_u64(8, 5).unwrap();
            let c = ir.add_op(m, OpSpec::Const(&five), None, None).unwrap();
            ir.replace_uses(val(ir, dc), val(ir, c)).unwrap();
            ir.kill_op(dc).unwrap();
        }),
        &mut s,
        &WordRefinement,
    )
    .unwrap();
}

#[test]
fn a_changed_register_input_breaks_refinement() {
    let mut d = design();
    let m = d.m;
    let err = run(&mut d, |ir| {
        let reg = find(ir, m, OpKind::Reg);
        let b = val(ir, ir.ops_of(m)[1]);
        ir.set_arg(reg, 1, b).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
    assert!(
        err.payload["what"]
            .as_str()
            .unwrap()
            .contains("next state of word.reg \"q[7:0]\""),
        "{}",
        err.payload
    );
}

#[test]
fn a_removed_register_cannot_be_paired() {
    let mut d = design();
    let m = d.m;
    let err = run(&mut d, |ir| {
        let reg = find(ir, m, OpKind::Reg);
        let a = val(ir, ir.ops_of(m)[0]);
        ir.replace_uses(val(ir, reg), a).unwrap();
        ir.kill_op(reg).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0003.as_str());
    assert!(err.message.contains("is missing"), "{}", err.message);
    assert!(err.message.contains("word.reg"));
}

#[test]
fn an_added_register_cannot_be_paired() {
    let mut d = design();
    let m = d.m;
    let err = run(&mut d, |ir| {
        let ops = ir.ops_of(m);
        let (a, clk) = (val(ir, ops[0]), val(ir, ops[2]));
        ir.add_op(
            m,
            OpSpec::Reg {
                name: "extra[7:0]",
                clk,
                d: a,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0003.as_str());
    assert!(err.message.contains("is new"), "{}", err.message);
}

#[test]
fn a_new_module_cannot_be_paired() {
    let mut d = design();
    let err = run(&mut d, |ir| {
        ir.add_module("extra").unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0003.as_str());
    assert!(err.message.contains("extra"));
}

#[test]
fn a_module_that_cannot_be_evaluated_is_syn0004() {
    // A cycle that only the evaluator sees: the check is called without the verifier.
    let mut d = design();
    let m = d.m;
    let mut cyc = d.s.clone();
    let and = find(&cyc.ir, m, OpKind::And);
    cyc.ir.set_arg(and, 0, val(&cyc.ir, and)).unwrap();
    let err = WordRefinement
        .check(&cyc, &d.s, &(), &env(), 4)
        .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0004.as_str());
    assert!(
        err.message.contains("top before the pass"),
        "{}",
        err.message
    );
    assert_eq!(err.payload["code"], "WRD0104");
    // And the other way round.
    let err = WordRefinement
        .check(&d.s, &cyc, &(), &env(), 4)
        .unwrap_err();
    assert_eq!(err.payload["side"], "after");
    d.s = cyc;
}

#[test]
fn the_same_seed_and_step_give_the_same_mismatch() {
    let one = || {
        let mut d = design();
        let m = d.m;
        run(&mut d, swap_and(OpKind::Or, m)).unwrap_err().payload
    };
    assert_eq!(one(), one());
}

#[test]
fn the_pattern_count_decides_how_many_patterns_run() {
    // Every pattern but the 6th agrees is not constructible; instead check that the work is
    // charged per pattern.
    let mut d = design();
    let mut e = env();
    e.knobs.insert(
        "synth.self_check_patterns".into(),
        sc_api::knob::KnobValue::Int(3),
    );
    let one = d.s.work();
    let r = run_pass(
        &mut e,
        &mut Edit(|_: &mut WordIr| {}),
        &mut d.s,
        &WordRefinement,
    )
    .unwrap();
    assert_eq!(r.patterns, 3);
    assert_eq!(r.work, 2 * one * 4);
}
