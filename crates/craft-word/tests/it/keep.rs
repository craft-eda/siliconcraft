//! The keep flag of a register or latch: text form, accessors and the verifier.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use craft_db::Db;
use craft_word::text::print;
use craft_word::{OpKind, parse};

const TEXT: &str = "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i4\n  \
    %2 = reg \"q[3:0]\" %0, %1 keep : i4\n  %3 = reg \"p[3:0]\" %0, %1 : i4\n  \
    %4 = latch \"l[3:0]\" %0, %1 keep : i4\n  %5 = latch \"m[3:0]\" %0, %1 : i4\n  \
    output \"y\" %2\n}\n";

#[test]
fn keep_is_read_printed_and_set() {
    let mut db = Db::new();
    let mut txn = db.begin();
    let (mut ir, _) = parse(TEXT, "t", &mut txn).unwrap();
    let m = ir.modules()[0];
    let state: Vec<_> = ir
        .ops_of(m)
        .into_iter()
        .filter(|&o| matches!(ir.op_kind(o), OpKind::Reg | OpKind::Latch))
        .collect();
    let keeps: Vec<bool> = state.iter().map(|&o| ir.op_keep(o)).collect();
    assert_eq!(keeps, [true, false, true, false]);
    assert_eq!(print(&ir, txn.design()), TEXT);
    ir.set_op_keep(state[1], true).unwrap();
    assert!(ir.op_keep(state[1]));
    ir.set_op_keep(state[0], false).unwrap();
    assert!(!ir.op_keep(state[0]));
    assert!(print(&ir, txn.design()).contains("\"p[3:0]\" %0, %1 keep"));
}

#[test]
fn keep_is_refused_on_a_combinational_op() {
    let mut db = Db::new();
    let mut txn = db.begin();
    let (mut ir, _) = parse(TEXT, "t", &mut txn).unwrap();
    let m = ir.modules()[0];
    let input = ir.ops_of(m).into_iter().next().unwrap();
    let e = ir.set_op_keep(input, true).unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0103");
}
