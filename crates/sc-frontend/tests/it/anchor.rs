//! `anchor_undefs`: every `undef` op gets the number of its place among the `undef` ops of its
//! module, and no other op gets an anchor.

#![allow(clippy::unwrap_used, reason = "tests")]

use sc_frontend::lower::anchor_undefs;
use sc_word::{Anchor, OpId, OpKind, OpSpec, WordIr};

fn module(ir: &mut WordIr, name: &str, undefs: u32) -> Vec<OpId> {
    let m = ir.add_module(name).unwrap();
    ir.add_op(
        m,
        OpSpec::Input {
            name: "a",
            width: 2,
        },
        None,
        None,
    )
    .unwrap();
    (0..undefs)
        .map(|_| {
            let u = ir
                .add_op(m, OpSpec::Undef { width: 2 }, None, None)
                .unwrap();
            ir.add_op(m, OpSpec::Const(&sc_word::Bits::zero(2)), None, None)
                .unwrap();
            u
        })
        .collect()
}

#[test]
fn undef_ops_are_numbered_in_creation_order_in_each_module() {
    let mut ir = WordIr::new();
    let a = module(&mut ir, "a", 3);
    let b = module(&mut ir, "b", 2);
    anchor_undefs(&mut ir);
    for (k, op) in a.iter().enumerate() {
        assert_eq!(
            ir.op_anchor(*op),
            Some(Anchor::source(u32::try_from(k).unwrap()))
        );
    }
    // The numbering starts again in the next module.
    for (k, op) in b.iter().enumerate() {
        assert_eq!(
            ir.op_anchor(*op),
            Some(Anchor::source(u32::try_from(k).unwrap()))
        );
    }
    // Nothing else is anchored.
    for o in 0..ir.op_count() {
        let op = OpId::new(o);
        assert_eq!(
            ir.op_anchor(op).is_some(),
            ir.op_kind(op) == OpKind::Undef,
            "{op}"
        );
    }
}

#[test]
fn a_killed_undef_op_takes_no_number_and_the_golden_copy_holds_the_anchors() {
    let mut ir = WordIr::new();
    let ops = module(&mut ir, "a", 3);
    ir.kill_ops(&[ops[0]]).unwrap();
    anchor_undefs(&mut ir);
    assert_eq!(ir.op_anchor(ops[1]), Some(Anchor::source(0)));
    assert_eq!(ir.op_anchor(ops[2]), Some(Anchor::source(1)));
    let golden = ir.golden();
    assert_eq!(golden.op_anchor(ops[2]), Some(Anchor::source(1)));
    assert!(golden.content_eq(&ir.golden()));
}
