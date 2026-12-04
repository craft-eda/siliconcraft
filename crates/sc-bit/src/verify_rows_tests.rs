//! Tests of the verifier on touched rows: each rule of a gate is broken by an edit of one row
//! and the code and the message are asserted; rows that were not touched are not read.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use crate::*;

fn base() -> (BitIr, BModuleId, [Lit; 3]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    (ir, m, [a, b, c])
}

#[test]
fn a_dead_operand_is_bit0101_with_the_message_of_the_verifier() {
    let (mut ir, m, [a, b, c]) = base();
    let g = ir.and(m, a, b, None).unwrap();
    let k = ir.and(m, g, c, None).unwrap();
    ir.nodes.alive.set(g.node().raw(), false);
    let d = ir.verify_rows(m, &[k.node()]);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "BIT0101");
    let whole = verify(&ir, &crate::verify_tests::regions(4));
    let same = whole
        .diags
        .iter()
        .any(|w| w.code().as_str() == "BIT0101" && w.message == d[0].message);
    assert!(same, "{:?} against {:?}", d[0].message, whole.diags);
    assert!(d[0].message.contains("which is dead"), "{}", d[0].message);
}

#[test]
fn an_operand_of_another_module_is_bit0101() {
    let (mut ir, m, [a, b, _]) = base();
    let other = ir.add_module("other");
    let x = ir.add_input(other, "x", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    ir.nodes.fanin.set(g.node().raw(), [a.raw(), x.raw()]);
    let d = ir.verify_rows(m, &[g.node()]);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "BIT0101");
    assert!(
        d[0].message.contains("is in another module"),
        "{}",
        d[0].message
    );
}

#[test]
fn unsorted_operands_are_bit0102() {
    let (mut ir, m, [a, b, _]) = base();
    let g = ir.and(m, a, b, None).unwrap();
    ir.nodes.fanin.set(g.node().raw(), [b.raw(), a.raw()]);
    let d = ir.verify_rows(m, &[g.node()]);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "BIT0102");
    assert!(
        d[0].message.ends_with("operands are not sorted by literal"),
        "{}",
        d[0].message
    );
}

#[test]
fn rows_that_were_not_touched_and_dead_rows_are_not_read() {
    let (mut ir, m, [a, b, c]) = base();
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    ir.nodes.fanin.set(g.node().raw(), [b.raw(), a.raw()]);
    let x = ir.and(m, a, c, None).unwrap();
    assert_eq!(ir.verify_rows(m, &[x.node()]).len(), 0);
    assert_eq!(ir.verify_rows(m, &[]).len(), 0);
    ir.nodes.alive.set(h.node().raw(), false);
    assert_eq!(ir.verify_rows(m, &[h.node()]).len(), 0);
}
