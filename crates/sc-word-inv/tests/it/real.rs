//! The whole chain with the real rIC3 (`SC_RIC3`), ignored by default.

use sc_word_inv::{Outcome, prove};
use sc_word_lean::export;

use crate::designs::{
    CHAIN, COUNTER, COUNTER_BAD, FIFO, MON_FIFO, MON_NOT5_ASSUME_D, MON_OK_FLAG, MON_READS_D,
    MON_STICKY, TWO_REGS, WRAPPED, mon_not5,
};
use crate::harness::{mon_spec, mons_spec, package, read, ric3, spec};

fn chain(design: &str, s: &sc_word_inv::InvSpec) -> Outcome {
    chain_text(design, s).0
}

/// The outcome and the Lean file (empty without a proof).
fn chain_text(design: &str, s: &sc_word_inv::InvSpec) -> (Outcome, String) {
    let ir = read(design);
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let pkg = package(dir.path());
    let lean = export(&ir, &s.top).unwrap_or_else(|d| panic!("{d:#?}"));
    let (_, out) = prove(&ir, s, &lean, &dir.path().join("work"), &ric3(), &pkg)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    if let Outcome::Proved(p) = &out {
        eprintln!(
            "invariant: {} gates, {} bits, {} roots; rIC3 {:?}, Lean {:?}",
            p.invariant.gates(),
            p.invariant.bits(),
            p.invariant.roots.len(),
            p.ric3,
            p.lean.wall
        );
    }
    let text = match &out {
        Outcome::Proved(p) => std::fs::read_to_string(&p.file).unwrap_or_default(),
        _ => String::new(),
    };
    (out, text)
}

fn assert_proved(out: &Outcome) {
    match out {
        Outcome::Proved(p) => assert!(p.lean.accepted, "{}", p.lean.output),
        other => panic!("not proved: {other:?}"),
    }
}

#[test]
#[ignore = "needs SC_RIC3"]
fn the_bounded_counter_is_proved() {
    assert_proved(&chain(COUNTER, &spec("counter", "clk", "rst", false, "ok")));
}

#[test]
#[ignore = "needs SC_RIC3"]
fn the_two_entry_fifo_keeps_its_valid_bits_contiguous() {
    assert_proved(&chain(FIFO, &spec("fifo2", "clk", "rst", false, "ok")));
}

#[test]
#[ignore = "needs SC_RIC3"]
fn the_chain_is_proved() {
    assert_proved(&chain(CHAIN, &spec("chain", "clk", "rst", false, "ok")));
}

#[test]
#[ignore = "needs SC_RIC3"]
fn a_counter_in_an_instance_is_proved() {
    assert_proved(&chain(
        WRAPPED,
        &spec("wrap", "clk_i", "rst_ni", true, "ok_o"),
    ));
}

#[test]
#[ignore = "needs SC_RIC3"]
fn a_false_property_gives_a_witness_and_no_theorem() {
    match chain(COUNTER_BAD, &spec("counter", "clk", "rst", false, "ok")) {
        Outcome::Falsified { witness } => {
            // The witness names bad 0 and starts at a state with the reset held at step 0.
            assert!(witness.starts_with("1\nb0\n"), "{witness}");
            assert!(witness.trim_end().ends_with('.'), "{witness}");
        }
        other => panic!("expected a counterexample: {other:?}"),
    }
}

#[test]
#[ignore = "needs SC_RIC3"]
fn a_monitor_over_the_fifo_registers_is_proved() {
    let (out, text) = chain_text(FIFO, &mon_spec("fifo2", "clk", "rst", false, MON_FIFO));
    assert_proved(&out);
    // The theorem speaks about the Lean state of the exported design.
    assert!(text.contains("def mon_in"), "{text}");
    assert!(text.contains("(d.v1)"), "{text}");
}

#[test]
#[ignore = "needs SC_RIC3"]
fn an_assumption_on_an_input_makes_the_property_provable() {
    let spec = mon_spec("tworegs", "clk", "rst", false, MON_NOT5_ASSUME_D);
    let (out, text) = chain_text(TWO_REGS, &spec);
    assert_proved(&out);
    assert!(text.contains("(ha : asm i s f g = true)"), "{text}");
    assert!(text.contains("theorem reach_safe"), "{text}");
}

#[test]
#[ignore = "needs SC_RIC3"]
fn without_the_assumption_the_property_is_false() {
    // The same monitor without `assume_d`: `d` can be 5.
    let text = MON_NOT5_ASSUME_D.replace("assume_d", "other_d");
    // `other_d` is then a property too, which is false as well; the first bad is enough.
    let out = chain(TWO_REGS, &mon_spec("tworegs", "clk", "rst", false, &text));
    assert!(matches!(out, Outcome::Falsified { .. }), "{out:?}");
}

#[test]
#[ignore = "needs SC_RIC3"]
fn a_wrong_binding_gives_a_counterexample() {
    // The adjacent register `q` takes the free input `e`, so it can be 5.
    let out = chain(
        TWO_REGS,
        &mon_spec("tworegs", "clk", "rst", false, &mon_not5("reg:q[3:0]")),
    );
    assert!(matches!(out, Outcome::Falsified { .. }), "{out:?}");
}

#[test]
#[ignore = "needs SC_RIC3"]
fn lean_needs_the_assumption_in_the_step_theorem() {
    let s = mon_spec("tworegs", "clk", "rst", false, MON_NOT5_ASSUME_D);
    let ir = read(TWO_REGS);
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let pkg = package(dir.path());
    let lean = export(&ir, "tworegs").unwrap_or_else(|d| panic!("{d:#?}"));
    let (_, out) = prove(&ir, &s, &lean, &dir.path().join("work"), &ric3(), &pkg)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let Outcome::Proved(p) = out else {
        panic!("not proved: {out:?}");
    };
    assert!(p.lean.accepted, "{}", p.lean.output);
    // The step theorem with the assumption weakened to a true statement: an input of 5 breaks
    // the invariant, so Lean refuses it.
    let text = std::fs::read_to_string(&p.file).unwrap_or_else(|e| panic!("{e}"));
    let at = text
        .find("theorem inv_ind")
        .unwrap_or_else(|| panic!("no inv_ind"));
    let (head, tail) = text.split_at(at);
    let mutant = format!(
        "{head}{}",
        tail.replacen("(ha : asm i s f g = true)", "(ha : true = true)", 1)
    );
    let path = dir.path().join("mutant.lean");
    std::fs::write(&path, mutant).unwrap_or_else(|e| panic!("{e}"));
    let c = pkg.check(&path).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(!c.accepted, "{}", c.output);
    // It is the solver that refuses it, with a counterexample, not a syntax error.
    assert!(c.output.contains("counterexample"), "{}", c.output);
}

#[test]
#[ignore = "needs SC_RIC3"]
fn a_monitor_register_that_keeps_its_value_makes_the_property_provable() {
    // D is free at the start and constant; the assumption says d = D; r is 0 or D.
    let (out, text) = chain_text(
        TWO_REGS,
        &mon_spec("tworegs", "clk", "rst", false, MON_STICKY),
    );
    assert_proved(&out);
    assert!(text.contains("structure St where"), "{text}");
    assert!(text.contains("s.m.inst_u_mon.D_3_0"), "{text}");
}

#[test]
#[ignore = "needs SC_RIC3"]
fn without_the_monitor_assumption_the_register_property_is_false() {
    let text = MON_STICKY.replace("assume_d_is_D", "other_d_is_D");
    let out = chain(TWO_REGS, &mon_spec("tworegs", "clk", "rst", false, &text));
    assert!(matches!(out, Outcome::Falsified { .. }), "{out:?}");
}

#[test]
#[ignore = "needs SC_RIC3"]
fn a_property_monitor_binds_to_the_register_of_another() {
    let s = mons_spec(
        "tworegs",
        "clk",
        "rst",
        false,
        &[(MON_STICKY, "mon"), (MON_READS_D, "mon2")],
    );
    assert_proved(&chain(TWO_REGS, &s));
}

#[test]
#[ignore = "needs SC_RIC3"]
fn a_sticky_flag_reset_by_the_design_reset_is_proved() {
    assert_proved(&chain(
        TWO_REGS,
        &mon_spec("tworegs", "clk", "rst", false, MON_OK_FLAG),
    ));
}
