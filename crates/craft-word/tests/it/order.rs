//! `WordIr::topological_order` and `WordIr::reorder_module`: every combinational op after the combinational ops it reads, state
//! and instances in their order, names, marks and wires kept.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "a test panics on failure; x, p, q, r are values"
)]

use craft_core::id::DpRegionId;
use craft_word::{OpKind, OpSpec, ValueId, WordIr, text};

/// Every module in topological order.
fn sorted(ir: &WordIr) -> WordIr {
    let mut t = ir.clone();
    for m in t.modules() {
        let order = t.topological_order(m);
        t.reorder_module(m, &order).unwrap();
    }
    t
}

fn v(ir: &WordIr, op: craft_word::OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// `q = and(p, x)`, a register `r` of `q`, an output, and then `late = or(x, x)` that `q` reads
/// instead of `p`: a reader before its operand.
fn late() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let add = |ir: &mut WordIr, spec: OpSpec<'_>, tag: Option<DpRegionId>| {
        ir.add_op(m, spec, tag, None).unwrap()
    };
    let clk = add(
        &mut ir,
        OpSpec::Input {
            name: "clk",
            width: 1,
        },
        None,
    );
    let x = add(
        &mut ir,
        OpSpec::Input {
            name: "x",
            width: 4,
        },
        None,
    );
    let (clk, x) = (v(&ir, clk), v(&ir, x));
    let p = add(
        &mut ir,
        OpSpec::Nary {
            kind: OpKind::Not,
            args: &[x],
        },
        None,
    );
    let p = v(&ir, p);
    let q = add(
        &mut ir,
        OpSpec::Nary {
            kind: OpKind::And,
            args: &[p, x],
        },
        Some(DpRegionId::new(2)),
    );
    let qv = v(&ir, q);
    let r = add(
        &mut ir,
        OpSpec::Reg {
            name: "r[3:0]",
            clk,
            d: qv,
            en: None,
            reset: None,
        },
        None,
    );
    let rv = v(&ir, r);
    add(
        &mut ir,
        OpSpec::Output {
            name: "o",
            value: qv,
        },
        None,
    );
    add(
        &mut ir,
        OpSpec::Output {
            name: "o2",
            value: rv,
        },
        None,
    );
    let late = add(
        &mut ir,
        OpSpec::Nary {
            kind: OpKind::Or,
            args: &[x, x],
        },
        None,
    );
    let late = v(&ir, late);
    ir.set_arg(q, 0, late).unwrap();
    ir
}

fn index(ir: &WordIr, kind: OpKind) -> usize {
    ir.ops_of(ir.modules()[0])
        .iter()
        .position(|o| ir.op_kind(*o) == kind)
        .unwrap()
}

#[test]
fn a_reader_comes_after_an_operand_that_was_added_later() {
    let ir = late();
    assert!(
        index(&ir, OpKind::Or) > index(&ir, OpKind::And),
        "the input is out of order"
    );
    let t = sorted(&ir);
    assert!(index(&t, OpKind::Or) < index(&t, OpKind::And));
    // The unread op that the edit left stays, and nothing else is added or lost.
    assert_eq!(
        t.ops_of(t.modules()[0]).len(),
        ir.ops_of(ir.modules()[0]).len()
    );
}

#[test]
fn ports_state_marks_and_names_stay() {
    let ir = late();
    let t = sorted(&ir);
    let m = t.modules()[0];
    let kinds: Vec<OpKind> = t.ops_of(m).iter().map(|o| t.op_kind(*o)).collect();
    let state: Vec<OpKind> = kinds
        .iter()
        .copied()
        .filter(|k| matches!(k, OpKind::Input | OpKind::Output | OpKind::Reg))
        .collect();
    assert_eq!(
        state,
        [
            OpKind::Input,
            OpKind::Input,
            OpKind::Output,
            OpKind::Output,
            OpKind::Reg
        ]
    );
    let and = t
        .ops_of(m)
        .into_iter()
        .find(|o| t.op_kind(*o) == OpKind::And)
        .unwrap();
    assert_eq!(t.op_dp_region(and), Some(DpRegionId::new(2)));
    // The output port stays where it was and reads the new value.
    let o = t
        .ops_of(m)
        .into_iter()
        .find(|o| t.op_kind(*o) == OpKind::Output)
        .unwrap();
    assert_eq!(t.op_args(o)[0], ValueId::new(t.op_results(and).start));
    // The text form prints the names, and the order of the ops is the order of the text.
    let mut db = craft_db::Db::new();
    let mut txn = db.begin();
    txn.add_dp_region("a");
    txn.add_dp_region("b");
    txn.add_dp_region("c");
    let _ = txn.commit("regions");
    let design = db.snapshot().design.clone();
    let printed = text::print(&t, &design);
    assert!(
        printed.contains("\"r[3:0]\"") && printed.contains("output \"o2\""),
        "{printed}"
    );
}

#[test]
fn an_ordered_module_is_its_own_topological_form() {
    let t = sorted(&late());
    let again = sorted(&t);
    assert!(text::structurally_equal(&t, &again));
}
