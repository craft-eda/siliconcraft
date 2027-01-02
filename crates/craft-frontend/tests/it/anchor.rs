//! `anchor_undefs`: every `undef` op gets the number of its place among the `undef` ops of its
//! module, and no other op gets an anchor.

#![allow(clippy::unwrap_used, reason = "tests")]

use craft_frontend::lower::anchor_undefs;
use craft_word::{Anchor, OpId, OpKind, OpSpec, WordIr};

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
            ir.add_op(m, OpSpec::Const(&craft_word::Bits::zero(2)), None, None)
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

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "values and ops of a small module: x, c, u, g, s and the module m"
)]
fn array_get_and_shiftx_ops_share_the_numbering_of_the_undef_ops() {
    // An index past the end and bits past the end are free values, which the passes
    // `expand_array_get` and `expand_shiftx` name by the anchor of the op that makes them
    // (`SYN1707` without one).
    let mut ir = WordIr::new();
    let m = ir.add_module("a").unwrap();
    let add = |ir: &mut WordIr, spec: OpSpec<'_>| {
        let op = ir.add_op(m, spec, None, None).unwrap();
        (op, craft_word::ValueId::new(ir.op_results(op).start))
    };
    let (_, x) = add(
        &mut ir,
        OpSpec::Input {
            name: "x",
            width: 2,
        },
    );
    let (u, _) = add(&mut ir, OpSpec::Undef { width: 2 });
    let (_, c) = add(&mut ir, OpSpec::Const(&craft_word::Bits::zero(4)));
    let ty = craft_word::Ty::array(2, 2).unwrap();
    let (_, arr) = add(&mut ir, OpSpec::Bitcast { a: c, to: ty });
    let (g, _) = add(&mut ir, OpSpec::ArrayGet { a: arr, i: x });
    let (s, _) = add(
        &mut ir,
        OpSpec::Shiftx {
            a: x,
            start: x,
            width: 1,
        },
    );
    anchor_undefs(&mut ir);
    assert_eq!(ir.op_anchor(u), Some(Anchor::source(0)));
    assert_eq!(ir.op_anchor(g), Some(Anchor::source(1)));
    assert_eq!(ir.op_anchor(s), Some(Anchor::source(2)));
    // The bitcast and the others carry none.
    let anchored = (0..ir.op_count())
        .filter(|o| ir.op_anchor(OpId::new(*o)).is_some())
        .count();
    assert_eq!(anchored, 3);
}

#[test]
fn a_read_port_gets_an_anchor_in_creation_order_with_the_other_free_values() {
    let mut ir = WordIr::new();
    let m = ir.add_module("m").unwrap();
    let op = |ir: &mut WordIr, spec: OpSpec<'_>| {
        let o = ir.add_op(m, spec, None, None).unwrap();
        (o, craft_word::ValueId::new(ir.op_results(o).start))
    };
    let (_, addr) = op(
        &mut ir,
        OpSpec::Input {
            name: "a",
            width: 2,
        },
    );
    let (_, mem) = op(
        &mut ir,
        OpSpec::Memory {
            name: "mem[0:3][7:0]",
            rows: 4,
            width: 8,
        },
    );
    let (u, _) = op(&mut ir, OpSpec::Undef { width: 2 });
    let (r, _) = op(&mut ir, OpSpec::ReadPort { mem, addr });
    anchor_undefs(&mut ir);
    assert_eq!(ir.op_anchor(u), Some(Anchor::source(0)));
    assert_eq!(ir.op_anchor(r), Some(Anchor::source(1)));
}
