//! The read-only accessors that readers outside the crate use instead of the attribute words:
//! `WordIr::reg_shape` and `WordIr::icmp_pred`.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use craft_db::Db;
use craft_word::{OpKind, Pred, RegShape, ResetKind, WordIr, parse};

fn read(text: &str) -> WordIr {
    let mut db = Db::new();
    let mut txn = db.begin();
    parse(text, "t", &mut txn)
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0
}

fn first(ir: &WordIr, kind: OpKind) -> craft_word::OpId {
    let m = ir.modules()[0];
    ir.ops_of(m)
        .into_iter()
        .find(|o| ir.op_kind(*o) == kind)
        .unwrap()
}

#[test]
fn reg_shape_follows_the_flags() {
    for (tail, enable, reset) in [
        ("", false, None),
        (" en %3", true, None),
        (" rst sync %2, %4", false, Some(ResetKind::Sync)),
        (" en %3 rst sync %2, %4", true, Some(ResetKind::Sync)),
        (" rst async %2, %5", false, Some(ResetKind::Async)),
        (" en %3 rst async %2, %5", true, Some(ResetKind::Async)),
    ] {
        let text = format!(
            "sc.word 1\nmodule \"top\" {{\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i4\n  \
             %2 = input \"r\" : i1\n  %3 = input \"e\" : i1\n  %4 = input \"v\" : i4\n  \
             %5 = const 0x1 : i4\n  %6 = reg \"q[3:0]\" %0, %1{tail} : i4\n  output \"q\" %6\n}}\n"
        );
        let ir = read(&text);
        let op = first(&ir, OpKind::Reg);
        assert_eq!(ir.reg_shape(op), Some(RegShape { enable, reset }), "{tail}");
        // The operands are the clock, the data, the enable and the reset with its value.
        let want = 2 + usize::from(enable) + 2 * usize::from(reset.is_some());
        assert_eq!(ir.op_args(op).len(), want, "{tail}");
    }
}

#[test]
fn reg_shape_is_none_for_other_ops() {
    let ir = read("sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  output \"y\" %0\n}\n");
    assert_eq!(ir.reg_shape(first(&ir, OpKind::Input)), None);
}

#[test]
fn icmp_pred_reads_the_predicate() {
    let preds = [
        ("eq", Pred::Eq),
        ("ne", Pred::Ne),
        ("ult", Pred::Ult),
        ("ule", Pred::Ule),
        ("ugt", Pred::Ugt),
        ("uge", Pred::Uge),
        ("slt", Pred::Slt),
        ("sle", Pred::Sle),
        ("sgt", Pred::Sgt),
        ("sge", Pred::Sge),
    ];
    for (name, pred) in preds {
        let text = format!(
            "sc.word 1\nmodule \"top\" {{\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  \
             %2 = icmp {name} %0, %1 : i1\n  output \"y\" %2\n}}\n"
        );
        let ir = read(&text);
        assert_eq!(ir.icmp_pred(first(&ir, OpKind::Icmp)), Some(pred), "{name}");
        assert_eq!(ir.icmp_pred(first(&ir, OpKind::Input)), None);
    }
}
