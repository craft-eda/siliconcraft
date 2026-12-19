//! The whole chain with the real rIC3 (`SC_RIC3`), ignored by default.

use sc_word_inv::{Outcome, prove};
use sc_word_lean::export;

use crate::designs::{CHAIN, COUNTER, COUNTER_BAD, FIFO, WRAPPED};
use crate::harness::{package, read, ric3, spec};

fn chain(design: &str, s: &sc_word_inv::InvSpec) -> Outcome {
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
    out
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
