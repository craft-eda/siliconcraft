//! The census of an AIG: an XOR shape counts as one gate.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; a, b, c are signals"
)]

use craft_bit::BitIr;
use craft_bit::aiger::{export_job, module_job};
use sc_synth::aig_estimate::{Prices, census};
use sc_synth::{DontUse, MatchLib};

#[test]
fn census_counts_an_xor_as_one_gate() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let (aig, _) = export_job(&ir, &module_job(&ir, m).unwrap()).unwrap();
    assert_eq!(aig.ands.len(), 4);
    let c = census(&aig);
    assert_eq!((c.ands, c.xors), (1, 1));
}

#[test]
fn census_keeps_a_shared_child_as_an_and() {
    // One child of the shape, `a & !b`, is also an output, so it stays an AND: one XOR and one
    // AND, the other child goes with the XOR.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let p = ir.and(m, a, b.not(), None).unwrap();
    let q = ir.and(m, a.not(), b, None).unwrap();
    let x = ir.and(m, p.not(), q.not(), None).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    ir.add_output(m, "p", 0, p).unwrap();
    let (aig, _) = export_job(&ir, &module_job(&ir, m).unwrap()).unwrap();
    let c = census(&aig);
    assert_eq!((c.ands, c.xors), (1, 1));
}

#[test]
fn a_library_without_xor_cannot_price_an_aig() {
    let d = DontUse::new(&["*xor*".to_owned(), "*xnor*".to_owned()]).unwrap();
    let lib = MatchLib::new(crate::common::fixture::libs(), &d).unwrap();
    let e = Prices::of(&lib).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0301");
    assert!(e.message.contains("XOR"), "{}", e.message);
}
