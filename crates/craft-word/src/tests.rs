//! Tests of the model and of the checkpoint sections.

#![allow(
    clippy::many_single_char_names,
    reason = "operands are named a, b, d, m"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::fact::FactSet;
use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointHash, ElemKind, read_owned, write};
use craft_db::{Db, Extension, SectionRegistry};
use proptest::prelude::*;

use crate::{
    Anchor, Bits, Leaf, MAX_WIDTH, OpId, OpKind, OpSpec, Pred, Reset, ResetKind, Role, SrcSpan,
    StrId, ValueId, WModuleId, WORD, WORD_GOLDEN, WordIr,
};

fn bits(width: u32, v: u64) -> Bits {
    Bits::from_u64(width, v).unwrap()
}

/// The first result of `op`.
fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    val(ir, op)
}

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let b = bits(width, v);
    let op = ir.add_op(m, OpSpec::Const(&b), None, None).unwrap();
    val(ir, op)
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> Result<OpId, Diagnostic> {
    ir.add_op(m, OpSpec::Nary { kind, args }, None, None)
}

fn code<T: std::fmt::Debug>(r: Result<T, Diagnostic>) -> String {
    r.unwrap_err().code().as_str().to_owned()
}

#[test]
fn add_op_checks_local_rules() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a8 = input(&mut ir, m, "a", 8);
    let b8 = input(&mut ir, m, "b", 8);
    let c4 = input(&mut ir, m, "c", 4);
    let s1 = input(&mut ir, m, "s", 1);
    let s2 = input(&mut ir, m, "s2", 2);

    assert_eq!(code(nary(&mut ir, m, OpKind::Add, &[a8, c4])), "WRD0101");
    assert_eq!(
        code(nary(&mut ir, m, OpKind::Sub, &[a8, b8, a8])),
        "WRD0102"
    );
    assert_eq!(
        code(nary(&mut ir, m, OpKind::Mul, &[a8, b8, a8])),
        "WRD0102"
    );
    assert_eq!(code(nary(&mut ir, m, OpKind::And, &[a8])), "WRD0102");
    assert_eq!(code(nary(&mut ir, m, OpKind::Not, &[a8, b8])), "WRD0102");
    assert_eq!(code(nary(&mut ir, m, OpKind::Concat, &[a8])), "WRD0102");
    assert!(nary(&mut ir, m, OpKind::Add, &[a8, b8, a8]).is_ok());
    assert!(nary(&mut ir, m, OpKind::Mul, &[a8, b8]).is_ok());
    assert!(nary(&mut ir, m, OpKind::Concat, &[a8, c4]).is_ok());
    // A kind that has no n-ary form.
    assert_eq!(
        code(nary(&mut ir, m, OpKind::Mux, &[s1, a8, b8])),
        "WRD0002"
    );

    let ex =
        |i: &mut WordIr, a, low, width| i.add_op(m, OpSpec::Extract { a, low, width }, None, None);
    assert_eq!(code(ex(&mut ir, a8, 6, 4)), "WRD0109");
    assert_eq!(code(ex(&mut ir, a8, u32::MAX, 4)), "WRD0109");
    assert_eq!(code(ex(&mut ir, a8, 0, 0)), "WRD0101");
    let ok = ex(&mut ir, a8, 4, 4).unwrap();
    assert_eq!(ir.value_width(val(&ir, ok)), 4);

    let ext =
        |ir: &mut WordIr, kind, a, width| ir.add_op(m, OpSpec::Ext { kind, a, width }, None, None);
    assert_eq!(code(ext(&mut ir, OpKind::Zext, a8, 8)), "WRD0101");
    assert_eq!(code(ext(&mut ir, OpKind::Sext, a8, 4)), "WRD0101");
    assert_eq!(
        code(ext(&mut ir, OpKind::Sext, a8, MAX_WIDTH + 1)),
        "WRD0101"
    );
    assert_eq!(code(ext(&mut ir, OpKind::Add, a8, 16)), "WRD0002");
    let z = ext(&mut ir, OpKind::Zext, a8, 12).unwrap();
    assert_eq!(ir.value_width(val(&ir, z)), 12);

    let rep = |ir: &mut WordIr, a, count| ir.add_op(m, OpSpec::Replicate { a, count }, None, None);
    assert_eq!(code(rep(&mut ir, a8, 0)), "WRD0109");
    assert_eq!(code(rep(&mut ir, a8, MAX_WIDTH)), "WRD0101");
    let r = rep(&mut ir, c4, 3).unwrap();
    assert_eq!(ir.value_width(val(&ir, r)), 12);
    assert_eq!(ir.op_attr(r), [3, 0]);

    let mux = |ir: &mut WordIr, sel, t, f| ir.add_op(m, OpSpec::Mux { sel, t, f }, None, None);
    assert_eq!(code(mux(&mut ir, s2, a8, b8)), "WRD0101");
    assert_eq!(code(mux(&mut ir, s1, a8, c4)), "WRD0101");
    assert!(mux(&mut ir, s1, a8, b8).is_ok());

    let oh = |ir: &mut WordIr, sel, data: &[ValueId]| {
        ir.add_op(m, OpSpec::OnehotMux { sel, data }, None, None)
    };
    assert_eq!(code(oh(&mut ir, s2, &[a8, b8, a8])), "WRD0101");
    assert_eq!(code(oh(&mut ir, s2, &[a8, c4])), "WRD0101");
    assert_eq!(code(oh(&mut ir, s1, &[a8])), "WRD0102");
    assert!(oh(&mut ir, s2, &[a8, b8]).is_ok());

    let icmp = |ir: &mut WordIr, a, b| {
        ir.add_op(
            m,
            OpSpec::Icmp {
                pred: Pred::Slt,
                a,
                b,
            },
            None,
            None,
        )
    };
    assert_eq!(code(icmp(&mut ir, a8, c4)), "WRD0101");
    let ic = icmp(&mut ir, a8, b8).unwrap();
    assert_eq!(ir.value_width(val(&ir, ic)), 1);
    assert_eq!(ir.op_attr(ic), [6, 0]);

    let tri = |ir: &mut WordIr, en, data| ir.add_op(m, OpSpec::Tristate { en, data }, None, None);
    assert_eq!(code(tri(&mut ir, s2, a8)), "WRD0101");
    assert!(tri(&mut ir, s1, a8).is_ok());

    // Width 0 and too wide.
    for width in [0, MAX_WIDTH + 1] {
        let r = ir.add_op(m, OpSpec::Input { name: "w", width }, None, None);
        assert_eq!(code(r), "WRD0101");
        let r = ir.add_op(m, OpSpec::Undef { width }, None, None);
        assert_eq!(code(r), "WRD0101");
    }
    let r = ir.add_op(
        m,
        OpSpec::Input {
            name: "w",
            width: MAX_WIDTH,
        },
        None,
        None,
    );
    assert!(r.is_ok());
    // Failed calls changed nothing: the next value ID follows the last good op.
    assert_eq!(
        ir.value_count(),
        ir.op_results(OpId::new(ir.op_count() - 1)).end
    );
}

#[test]
fn reg_checks() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let en = input(&mut ir, m, "en", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let d = input(&mut ir, m, "d", 8);
    let wide_zero = konst(&mut ir, m, 4, 0);
    let zero = konst(&mut ir, m, 8, 0);
    let dyn_value = input(&mut ir, m, "v", 8);
    let reg = |ir: &mut WordIr, clk, d, en, reset| {
        ir.add_op(
            m,
            OpSpec::Reg {
                name: "r1",
                clk,
                d,
                en,
                reset,
            },
            None,
            None,
        )
    };
    let rs = |kind, signal, value| {
        Some(Reset {
            kind,
            signal,
            value,
        })
    };

    let r = reg(&mut ir, clk, d, Some(en), rs(ResetKind::Async, rst, zero)).unwrap();
    assert_eq!(ir.op_attr(r)[0], 0b111);
    assert_eq!(ir.op_args(r), [clk, d, en, rst, zero]);
    assert_eq!(ir.value_width(val(&ir, r)), 8);
    let r = reg(&mut ir, clk, d, None, rs(ResetKind::Sync, rst, dyn_value)).unwrap();
    assert_eq!(ir.op_attr(r)[0], 0b010);
    assert_eq!(ir.op_args(r), [clk, d, rst, dyn_value]);
    let r = reg(&mut ir, clk, d, None, None).unwrap();
    assert_eq!(ir.op_attr(r)[0], 0);
    assert_eq!(ir.op_args(r), [clk, d]);
    let r = reg(&mut ir, clk, d, Some(en), None).unwrap();
    assert_eq!(ir.op_attr(r)[0], 1);

    // Widths.
    assert_eq!(code(reg(&mut ir, d, d, None, None)), "WRD0101");
    assert_eq!(code(reg(&mut ir, clk, d, Some(d), None)), "WRD0101");
    let e = reg(&mut ir, clk, d, None, rs(ResetKind::Async, rst, wide_zero));
    assert_eq!(code(e), "WRD0101");
    let e = reg(&mut ir, clk, d, None, rs(ResetKind::Sync, d, zero));
    assert_eq!(code(e), "WRD0101");

    // A reset under the enable needs the enable.
    let e = reg(&mut ir, clk, d, None, rs(ResetKind::SyncEn, rst, zero));
    assert_eq!(code(e), "WRD0122");
    let r = reg(
        &mut ir,
        clk,
        d,
        Some(en),
        rs(ResetKind::SyncEn, rst, dyn_value),
    )
    .unwrap();
    assert_eq!(ir.op_attr(r)[0], 0b1011);
    assert_eq!(ir.op_args(r), [clk, d, en, rst, dyn_value]);
}

#[test]
fn set_reg_controls_keeps_the_op_and_checks_like_add_op() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let en = input(&mut ir, m, "en", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let d = input(&mut ir, m, "d", 8);
    let narrow = input(&mut ir, m, "n", 4);
    let zero = konst(&mut ir, m, 8, 0);
    let r = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q[7:0]",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let q = val(&ir, r);
    let reset = |kind| {
        Some(Reset {
            kind,
            signal: rst,
            value: zero,
        })
    };
    ir.set_reg_controls(r, q, Some(en), reset(ResetKind::SyncEn))
        .unwrap();
    assert_eq!(ir.op_args(r), [clk, q, en, rst, zero]);
    assert_eq!(ir.op_attr(r)[0], 0b1011);
    assert_eq!(val(&ir, r), q);
    assert_eq!(ir.str(StrId::new(ir.op_attr(r)[1])), "q[7:0]");
    // The checks of add_op, and nothing changes on a failure.
    let e = ir.set_reg_controls(r, d, None, reset(ResetKind::SyncEn));
    assert_eq!(code(e), "WRD0122");
    assert_eq!(code(ir.set_reg_controls(r, narrow, None, None)), "WRD0101");
    let e = ir.set_reg_controls(
        r,
        d,
        None,
        Some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value: d,
        }),
    );
    assert_eq!(code(e), "WRD0109");
    assert_eq!(
        code(ir.set_reg_controls(ir.value_op(d), d, None, None)),
        "WRD0103"
    );
    assert_eq!(ir.op_args(r), [clk, q, en, rst, zero]);
    assert_eq!(ir.op_attr(r)[0], 0b1011);
}

#[test]
fn async_reset_value_not_const_is_wrd0109() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let d = input(&mut ir, m, "d", 8);
    let zero = konst(&mut ir, m, 8, 0);
    let not_const = nary(&mut ir, m, OpKind::Not, &[zero]).unwrap();
    let not_const = val(&ir, not_const);
    let reset = |value| {
        Some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value,
        })
    };
    for bad in [d, not_const] {
        let r = ir.add_op(
            m,
            OpSpec::Reg {
                name: "r2",
                clk,
                d,
                en: None,
                reset: reset(bad),
            },
            None,
            None,
        );
        assert_eq!(code(r), "WRD0109");
    }
    let good = ir.add_op(
        m,
        OpSpec::Reg {
            name: "r3",
            clk,
            d,
            en: None,
            reset: reset(zero),
        },
        None,
        None,
    );
    let good = good.unwrap();

    // The edits keep the rule: the value stays a const result.
    let other = konst(&mut ir, m, 8, 5);
    assert!(ir.set_arg(good, 3, other).is_ok());
    assert_eq!(code(ir.set_arg(good, 3, d)), "WRD0109");
    assert_eq!(code(ir.replace_uses(other, d)), "WRD0109");
    assert_eq!(ir.op_args(good)[3], other);
    assert_eq!(ir.replace_uses(other, zero).unwrap(), 1);
    // Data operands are not restricted.
    assert!(ir.set_arg(good, 1, zero).is_ok());
}

#[test]
fn reset_flag_bits_not_valid_is_wrd0109() {
    use crate::ir::check_reg_flags;
    for flags in [
        0b000, 0b001, 0b010, 0b011, 0b110, 0b111, 0b1011, 0b1_0000, 0b1_0111,
    ] {
        assert!(check_reg_flags(flags).is_ok(), "{flags:#b}");
    }
    for flags in [0b100, 0b101, 0b10_0000, 0b11_0111, u32::MAX] {
        assert_eq!(code(check_reg_flags(flags)), "WRD0109", "{flags:#b}");
    }
}

#[test]
fn reset_under_the_enable_without_an_enable_is_wrd0122() {
    use crate::ir::check_reg_flags;
    // Bit 3 needs the enable and the reset, and no asynchronous reset.
    for flags in [0b1000, 0b1001, 0b1010, 0b1111] {
        assert_eq!(code(check_reg_flags(flags)), "WRD0122", "{flags:#b}");
    }
}

#[test]
fn inst_checks_shape_and_references() {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    input(&mut ir, leaf, "a", 8);
    input(&mut ir, leaf, "b", 4);
    let y = input(&mut ir, leaf, "y_src", 1);
    ir.add_op(
        leaf,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let a8 = input(&mut ir, top, "a", 8);
    let b4 = input(&mut ir, top, "b", 4);

    let inst = |ir: &mut WordIr, callee, args: &[ValueId]| {
        ir.add_op(
            top,
            OpSpec::Inst {
                callee,
                name: "u",
                args,
            },
            None,
            None,
        )
    };
    // The ports of `leaf` are a, b, y_src (inputs) and y (output).
    assert_eq!(code(inst(&mut ir, leaf, &[a8])), "WRD0106");
    assert_eq!(code(inst(&mut ir, leaf, &[a8, b4])), "WRD0106");
    assert_eq!(code(inst(&mut ir, leaf, &[b4, a8, a8])), "WRD0106");
    assert_eq!(code(inst(&mut ir, WModuleId::new(9), &[a8])), "WRD0103");
    let s1 = input(&mut ir, top, "s", 1);
    let u = inst(&mut ir, leaf, &[a8, b4, s1]).unwrap();
    assert_eq!(ir.op_kind(u), OpKind::Inst);
    assert_eq!(ir.op_attr(u)[0], leaf.raw());
    assert_eq!(ir.str(crate::StrId::new(ir.op_attr(u)[1])), "u");
    assert_eq!(ir.op_results(u).len(), 1);
    assert_eq!(ir.value_width(val(&ir, u)), 1);
}

#[test]
fn killed_and_missing_operands_are_wrd0103() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let n = nary(&mut ir, m, OpKind::Not, &[a]).unwrap();
    let nv = val(&ir, n);
    ir.kill_op(n).unwrap();
    assert_eq!(code(nary(&mut ir, m, OpKind::Not, &[nv])), "WRD0103");
    assert_eq!(
        code(nary(&mut ir, m, OpKind::Not, &[ValueId::new(99)])),
        "WRD0103"
    );
    let r = ir.add_op(
        m,
        OpSpec::Input {
            name: "x",
            width: 1,
        },
        None,
        None,
    );
    assert!(r.is_ok());
    let r = ir.add_op(WModuleId::new(5), OpSpec::Undef { width: 1 }, None, None);
    assert_eq!(code(r), "WRD0103");
    assert_eq!(code(ir.kill_op(n)), "WRD0103");
    assert_eq!(code(ir.kill_op(OpId::new(99))), "WRD0103");
    assert_eq!(code(ir.set_arg(OpId::new(99), 0, a)), "WRD0103");
    assert_eq!(code(ir.replace_uses(nv, a)), "WRD0103");
    assert_eq!(ir.ops_of(m).len(), ir.op_count() as usize - 1);
    assert!(!ir.is_alive(n));
}

#[test]
fn results_follow_op_order() {
    let mut ir = WordIr::new();
    let callee = ir.add_module("callee").unwrap();
    let i0 = input(&mut ir, callee, "i0", 3);
    let o = |ir: &mut WordIr, name, v| {
        ir.add_op(callee, OpSpec::Output { name, value: v }, None, None)
            .unwrap()
    };
    let o0 = o(&mut ir, "o0", i0);
    let o1 = o(&mut ir, "o1", i0);
    let k = konst(&mut ir, callee, 5, 1);
    let o2 = o(&mut ir, "o2", k);
    // Port indices count inputs and outputs separately, in creation order.
    let ports: Vec<u32> = [OpId::new(0), o0, o1, o2]
        .iter()
        .map(|p| ir.op_attr(*p)[1])
        .collect();
    assert_eq!(ports, [0, 0, 1, 2]);
    assert_eq!(ir.op_results(o0).len(), 0);

    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 3);
    let before = ir.value_count();
    let inst = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee,
                name: "u0",
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    let r = ir.op_results(inst);
    assert_eq!((r.start, r.end), (before, before + 3));
    assert!(r.start > a.raw());
    let widths: Vec<u32> = r.map(|v| ir.value_width(ValueId::new(v))).collect();
    assert_eq!(widths, [3, 3, 5]);
    for v in ir.op_results(inst) {
        assert_eq!(ir.value_op(ValueId::new(v)), inst);
    }
    let next = nary(&mut ir, top, OpKind::Not, &[a]).unwrap();
    assert_eq!(ir.op_results(next).start, before + 3);
    assert_eq!(ir.modules(), [callee, top]);
    assert_eq!(ir.module_name(top), "top");
    assert_eq!(ir.str(crate::StrId::new(ir.op_attr(OpId::new(0))[0])), "i0");
}

#[test]
fn const_and_span_queries() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let wide = Bits::from_words(70, &[1, 2, 3]).unwrap();
    let c = ir
        .add_op(
            m,
            OpSpec::Const(&wide),
            Some(DpRegionId::new(2)),
            Some(SrcSpan {
                file: "a.v",
                start: 4,
                end: 9,
            }),
        )
        .unwrap();
    assert_eq!(ir.const_bits(c), wide);
    assert_eq!(ir.op_dp_region(c), Some(DpRegionId::new(2)));
    let s = ir.op_span(c).unwrap();
    assert_eq!((s.file, s.start, s.end), ("a.v", 4, 9));
    let d = ir
        .add_op(m, OpSpec::Undef { width: 3 }, None, None)
        .unwrap();
    assert!(ir.op_span(d).is_none());
    assert_eq!(ir.op_dp_region(d), None);
    assert_eq!(ir.op_attr(d), [0, 0]);
    assert_eq!(ir.ops_of(m), [c, d]);
}

#[test]
fn kill_used_op_is_wrd0001() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let n = nary(&mut ir, m, OpKind::Not, &[a]).unwrap();
    let nv = val(&ir, n);
    let user = nary(&mut ir, m, OpKind::Neg, &[nv]).unwrap();
    assert_eq!(code(ir.kill_op(n)), "WRD0001");
    ir.kill_op(user).unwrap();
    ir.kill_op(n).unwrap();
    assert_eq!(ir.ops_of(m).len(), 1);

    // A register that only feeds itself can be killed.
    let clk = input(&mut ir, m, "clk", 1);
    let d = input(&mut ir, m, "d", 8);
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "r4",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    ir.set_arg(reg, 1, val(&ir, reg)).unwrap();
    ir.kill_op(reg).unwrap();
}

#[test]
fn replace_uses_counts() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let c4 = input(&mut ir, m, "c", 4);
    let u1 = nary(&mut ir, m, OpKind::Not, &[a]).unwrap();
    let u2 = nary(&mut ir, m, OpKind::Neg, &[a]).unwrap();
    assert_eq!(code(ir.replace_uses(a, c4)), "WRD0101");
    assert_eq!(ir.op_args(u1), [a]);
    assert_eq!(ir.replace_uses(a, b).unwrap(), 2);
    assert_eq!(ir.op_args(u1), [b]);
    assert_eq!(ir.op_args(u2), [b]);
    assert_eq!(ir.replace_uses(a, b).unwrap(), 0);
    // Two operand slots of one op count twice.
    let add = nary(&mut ir, m, OpKind::Add, &[b, b]).unwrap();
    assert_eq!(ir.replace_uses(b, a).unwrap(), 4);
    assert_eq!(ir.op_args(add), [a, a]);
    // A killed user is not edited.
    ir.kill_op(u2).unwrap();
    assert_eq!(ir.replace_uses(a, b).unwrap(), 3);
    assert_eq!(ir.op_args(u2), [a]);
    // set_arg checks the width and the index.
    assert_eq!(code(ir.set_arg(u1, 0, c4)), "WRD0101");
    assert_eq!(code(ir.set_arg(u1, 1, a)), "WRD0103");
    assert_eq!(code(ir.set_arg(u1, 0, ValueId::new(500))), "WRD0103");
}

/// A module with `n` placeholders `undef : i8`, a `not` of each, and a constant for each.
fn placeholders(n: u32) -> (WordIr, WModuleId, Vec<ValueId>, Vec<ValueId>, Vec<OpId>) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let mut ph = Vec::new();
    let mut real = Vec::new();
    let mut users = Vec::new();
    for i in 0..n {
        let op = ir
            .add_op(m, OpSpec::Undef { width: 8 }, None, None)
            .unwrap();
        ph.push(val(&ir, op));
        real.push(konst(&mut ir, m, 8, u64::from(i % 256)));
        users.push(nary(&mut ir, m, OpKind::Not, &[ph[i as usize]]).unwrap());
    }
    (ir, m, ph, real, users)
}

#[test]
fn replace_uses_map_one_pass() {
    // One call replaces 10 000 placeholders.
    let (mut ir, _, ph, real, users) = placeholders(10_000);
    let map: BTreeMap<ValueId, ValueId> = ph.iter().copied().zip(real.iter().copied()).collect();
    assert_eq!(ir.replace_uses_map(&map).unwrap(), 10_000);
    for (u, r) in users.iter().zip(&real) {
        assert_eq!(ir.op_args(*u), [*r]);
    }
    // A second call finds nothing to change.
    assert_eq!(ir.replace_uses_map(&map).unwrap(), 0);

    // The text equals the text of one `replace_uses` per placeholder.
    let (mut one, _, ph, real, _) = placeholders(300);
    let (mut all, _, _, _, _) = placeholders(300);
    let map: BTreeMap<ValueId, ValueId> = ph.iter().copied().zip(real.iter().copied()).collect();
    for (p, r) in &map {
        one.replace_uses(*p, *r).unwrap();
    }
    assert_eq!(all.replace_uses_map(&map).unwrap(), 300);
    let design = craft_db::Design::new();
    assert_eq!(crate::print(&one, &design), crate::print(&all, &design));
    assert!(one.content_eq(&all));

    // An operand slot used twice counts twice; a killed user is left alone.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let add = nary(&mut ir, m, OpKind::Add, &[a, a]).unwrap();
    let dead = nary(&mut ir, m, OpKind::Not, &[a]).unwrap();
    ir.kill_op(dead).unwrap();
    assert_eq!(ir.replace_uses_map(&BTreeMap::from([(a, b)])).unwrap(), 2);
    assert_eq!(ir.op_args(add), [b, b]);
    assert_eq!(ir.op_args(dead), [a]);
}

#[test]
fn replace_uses_map_rejects_chain() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let c = input(&mut ir, m, "c", 8);
    let c4 = input(&mut ir, m, "c4", 4);
    let user = nary(&mut ir, m, OpKind::Not, &[a]).unwrap();
    // `b` is a key and a value.
    let chain = BTreeMap::from([(a, b), (b, c)]);
    let e = ir.replace_uses_map(&chain).unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0103");
    assert!(e.message.contains("chain"), "{}", e.message);
    // A pair that maps a value to itself is a chain of length one.
    assert_eq!(
        code(ir.replace_uses_map(&BTreeMap::from([(a, a)]))),
        "WRD0103"
    );
    // The widths must agree, and a failure changes nothing.
    let bad = BTreeMap::from([(a, b), (c, c4)]);
    assert_eq!(code(ir.replace_uses_map(&bad)), "WRD0101");
    assert_eq!(ir.op_args(user), [a]);
    // A missing value is `WRD0103`.
    let missing = BTreeMap::from([(ValueId::new(900), b)]);
    assert_eq!(code(ir.replace_uses_map(&missing)), "WRD0103");
    // An asynchronous reset value must stay a constant.
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let k = konst(&mut ir, m, 8, 3);
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "r5",
                clk,
                d: a,
                en: None,
                reset: Some(Reset {
                    kind: ResetKind::Async,
                    signal: rst,
                    value: k,
                }),
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        code(ir.replace_uses_map(&BTreeMap::from([(k, b)]))),
        "WRD0109"
    );
    assert_eq!(ir.op_args(reg)[3], k);
}

#[test]
fn killing_a_port_is_wrd0004() {
    let mut ir = WordIr::new();
    let m = ir.add_module("m").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let out = ir
        .add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: b,
            },
            None,
            None,
        )
        .unwrap();
    let (oa, ob) = (ir.value_op(a), ir.value_op(b));
    // `a` has no user, so only the port rule refuses it.
    assert_eq!(code(ir.kill_op(oa)), "WRD0004");
    assert_eq!(code(ir.kill_op(out)), "WRD0004");
    let e = ir.kill_ops(&[oa, ob]).unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0004");
    assert!(ir.is_alive(oa) && ir.is_alive(ob) && ir.is_alive(out));
}

#[test]
fn kill_ops_checks_users() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let n = nary(&mut ir, m, OpKind::Not, &[a]).unwrap();
    let nv = val(&ir, n);
    let neg = nary(&mut ir, m, OpKind::Neg, &[nv]).unwrap();
    let a_op = ir.value_op(a);
    let v = val(&ir, n);
    let c = nary(&mut ir, m, OpKind::Not, &[v]).unwrap();
    // A user outside the set is `WRD0001`, and nothing is killed.
    let e = ir.kill_ops(&[n, c]).unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0001");
    assert!(e.message.contains(&neg.to_string()), "{}", e.message);
    assert!(ir.is_alive(n) && ir.is_alive(neg) && ir.is_alive(c));
    // The users may be in the set, in any order, and an op may be listed twice.
    ir.kill_ops(&[c, neg, n, n]).unwrap();
    assert!(!ir.is_alive(n) && !ir.is_alive(neg) && !ir.is_alive(c));
    assert!(ir.is_alive(a_op));
    assert_eq!(ir.ops_of(m).len(), 1);
    // A dead op is `WRD0103`.
    assert_eq!(code(ir.kill_ops(&[n])), "WRD0103");
    // A register that feeds itself can be killed with `kill_ops`.
    let clk = input(&mut ir, m, "clk", 1);
    let d = input(&mut ir, m, "d", 8);
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "r6",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    ir.set_arg(reg, 1, val(&ir, reg)).unwrap();
    ir.kill_ops(&[reg]).unwrap();
    // An empty list does nothing.
    ir.kill_ops(&[]).unwrap();
}

#[derive(Clone, Debug)]
enum Step {
    Add(Option<u32>, usize),
    SetArg(usize, usize),
    Replace(usize, usize),
    Kill(usize),
    Clear(u32),
    Merge(u32, u32),
}

fn step() -> impl Strategy<Value = Step> {
    let region = 0u32..4;
    prop_oneof![
        3 => (proptest::option::of(region.clone()), 0usize..64).prop_map(|(r, a)| Step::Add(r, a)),
        2 => (0usize..64, 0usize..64).prop_map(|(o, v)| Step::SetArg(o, v)),
        1 => (0usize..64, 0usize..64).prop_map(|(a, b)| Step::Replace(a, b)),
        1 => (0usize..64).prop_map(Step::Kill),
        1 => region.clone().prop_map(Step::Clear),
        1 => (region.clone(), region).prop_map(|(a, b)| Step::Merge(a, b)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn dp_region_tags_change_only_by_clear_or_merge(
        steps in proptest::collection::vec(step(), 0..60)
    ) {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let first = input(&mut ir, m, "a", 8);
        let mut values = vec![first];
        // The model: a tag for every op, in op order.
        let mut model: Vec<Option<DpRegionId>> = vec![None];
        let region = |r: u32| DpRegionId::new(r);
        for s in steps {
            match s {
                Step::Add(r, a) => {
                    let args = [values[a % values.len()]];
                    if !ir.is_alive(ir.value_op(args[0])) {
                        continue;
                    }
                    let spec = OpSpec::Nary { kind: OpKind::Not, args: &args };
                    let op = ir.add_op(m, spec, r.map(region), None).unwrap();
                    values.push(val(&ir, op));
                    model.push(r.map(region));
                }
                Step::SetArg(o, v) => {
                    let op = OpId::new(u32::try_from(o % model.len()).unwrap());
                    let v = values[v % values.len()];
                    if ir.is_alive(op) && !ir.op_args(op).is_empty() && ir.is_alive(ir.value_op(v)) {
                        ir.set_arg(op, 0, v).unwrap();
                    }
                }
                Step::Replace(a, b) => {
                    let (a, b) = (values[a % values.len()], values[b % values.len()]);
                    if ir.is_alive(ir.value_op(a)) && ir.is_alive(ir.value_op(b)) {
                        ir.replace_uses(a, b).unwrap();
                    }
                }
                Step::Kill(o) => {
                    let op = OpId::new(u32::try_from(o % model.len()).unwrap());
                    if ir.is_alive(op) {
                        let _ = ir.kill_op(op);
                    }
                }
                Step::Clear(r) => {
                    let n = model.iter().filter(|t| **t == Some(region(r))).count();
                    prop_assert_eq!(ir.clear_dp_region(region(r)) as usize, n);
                    for t in &mut model {
                        if *t == Some(region(r)) {
                            *t = None;
                        }
                    }
                }
                Step::Merge(into, from) => {
                    let n = model
                        .iter()
                        .filter(|t| **t == Some(region(from)) && from != into)
                        .count();
                    prop_assert_eq!(ir.merge_dp_region(region(into), region(from)) as usize, n);
                    for t in &mut model {
                        if *t == Some(region(from)) {
                            *t = Some(region(into));
                        }
                    }
                }
            }
            for (i, want) in model.iter().enumerate() {
                let op = OpId::new(u32::try_from(i).unwrap());
                if ir.is_alive(op) {
                    prop_assert_eq!(ir.op_dp_region(op), *want);
                }
            }
        }
    }
}

/// A design that uses every kind of column: two modules, an instance, a register with an
/// asynchronous reset and an enable, a 70-bit constant, spans and two regions.
fn sample() -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let a = input(&mut ir, leaf, "a", 8);
    let b = input(&mut ir, leaf, "b", 8);
    let sum = nary(&mut ir, leaf, OpKind::Add, &[a, b]).unwrap();
    let sum = val(&ir, sum);
    ir.add_op(
        leaf,
        OpSpec::Output {
            name: "y",
            value: sum,
        },
        None,
        None,
    )
    .unwrap();

    let top = ir.add_module("top").unwrap();
    let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
    let span = |start| {
        Some(SrcSpan {
            file: "top.v",
            start,
            end: start + 3,
        })
    };
    let clk = input(&mut ir, top, "clk", 1);
    let en = input(&mut ir, top, "en", 1);
    let rst = input(&mut ir, top, "rst", 1);
    let d = input(&mut ir, top, "d", 8);
    let zero = konst(&mut ir, top, 8, 0);
    let wide = Bits::from_words(70, &[0xdead_beef, 7, 0x3f]).unwrap();
    ir.add_op(top, OpSpec::Const(&wide), Some(r1), span(40))
        .unwrap();
    ir.add_op(top, OpSpec::Undef { width: 4 }, None, None)
        .unwrap();
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u0",
                args: &[d, d],
            },
            Some(r0),
            span(0),
        )
        .unwrap();
    let y = val(&ir, u);
    let reg = OpSpec::Reg {
        name: "r7[7:0]",
        clk,
        d: y,
        en: Some(en),
        reset: Some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value: zero,
        }),
    };
    let q = ir.add_op(top, reg, Some(r0), span(10)).unwrap();
    let q = val(&ir, q);
    let s = ir
        .add_op(
            top,
            OpSpec::Extract {
                a: q,
                low: 2,
                width: 3,
            },
            None,
            None,
        )
        .unwrap();
    let _ = s;
    ir.add_op(
        top,
        OpSpec::Output {
            name: "q",
            value: q,
        },
        None,
        None,
    )
    .unwrap();
    // A library module and an instance of it.
    let cell = icg(&mut ir);
    ir.add_op(
        top,
        OpSpec::Inst {
            callee: cell,
            name: "g0",
            args: &[clk, en],
        },
        None,
        None,
    )
    .unwrap();
    ir
}

/// A library module `icg` with the inputs `CLK` and `GATE` and the output `GCLK`.
fn icg(ir: &mut WordIr) -> WModuleId {
    let c = ir.add_library_module("icg").unwrap();
    let clk = input(ir, c, "CLK", 1);
    let gate = input(ir, c, "GATE", 1);
    ir.add_op(
        c,
        OpSpec::LibraryOutput {
            name: "GCLK",
            width: 1,
            deps: &[clk, gate],
        },
        None,
        None,
    )
    .unwrap();
    c
}

#[test]
fn library_module_holds_only_ports() {
    let mut ir = WordIr::new();
    let c = icg(&mut ir);
    assert!(ir.is_library(c));
    assert_eq!(ir.module_name(c), "icg");
    let top = ir.add_module("top").unwrap();
    assert!(!ir.is_library(top));
    // The output of a library port has a width and no driver; its operands are the inputs
    // that it depends on.
    let out = ir.ops_of(c)[2];
    assert_eq!(ir.op_kind(out), OpKind::Output);
    assert_eq!(ir.op_args(out), [ValueId::new(0), ValueId::new(1)]);
    assert_eq!(ir.op_results(out).len(), 1);
    assert_eq!(ir.value_width(val(&ir, out)), 1);
    // Any other op of a library module is `WRD0118`; the output form of the other kind of module
    // is `WRD0119`.
    let a = input(&mut ir, c, "extra", 4);
    assert_eq!(ir.op_count(), 4);
    let e = nary(&mut ir, c, OpKind::Not, &[a]).unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0118");
    assert!(e.message.contains("icg"), "{}", e.message);
    let b = bits(1, 1);
    assert_eq!(code(ir.add_op(c, OpSpec::Const(&b), None, None)), "WRD0118");
    assert_eq!(
        code(ir.add_op(
            c,
            OpSpec::Output {
                name: "y",
                value: a
            },
            None,
            None
        )),
        "WRD0119"
    );
    let e = ir
        .add_op(
            top,
            OpSpec::LibraryOutput {
                name: "y",
                width: 1,
                deps: &[],
            },
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0119");
    assert!(e.message.contains("top"), "{}", e.message);
    // A dependency is an input, each once and in input order.
    let (clk, gate) = (ValueId::new(0), ValueId::new(1));
    let spec = |deps| OpSpec::LibraryOutput {
        name: "d",
        width: 1,
        deps,
    };
    for deps in [&[gate, clk][..], &[clk, clk], &[ValueId::new(2)]] {
        let e = ir.add_op(c, spec(deps), None, None).unwrap_err();
        assert_eq!(e.code().as_str(), "WRD0119", "{deps:?}");
    }
    // A failing call changes nothing.
    assert_eq!(ir.op_count(), 4);
    // The width of a library output is checked like any width.
    assert_eq!(
        code(ir.add_op(
            c,
            OpSpec::LibraryOutput {
                name: "z",
                width: 0,
                deps: &[]
            },
            None,
            None
        )),
        "WRD0101"
    );
}

#[test]
fn library_module_can_be_instantiated() {
    let mut ir = WordIr::new();
    let cell = icg(&mut ir);
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let en = input(&mut ir, top, "en", 1);
    let wide = input(&mut ir, top, "wide", 2);
    assert_eq!(
        code(ir.add_op(
            top,
            OpSpec::Inst {
                callee: cell,
                name: "g",
                args: &[clk]
            },
            None,
            None
        )),
        "WRD0106"
    );
    assert_eq!(
        code(ir.add_op(
            top,
            OpSpec::Inst {
                callee: cell,
                name: "g",
                args: &[clk, wide]
            },
            None,
            None
        )),
        "WRD0106"
    );
    let g = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: cell,
                name: "g",
                args: &[clk, en],
            },
            None,
            None,
        )
        .unwrap();
    // One result, as wide as the library output.
    assert_eq!(ir.op_results(g).len(), 1);
    assert_eq!(ir.value_width(val(&ir, g)), 1);
    // Unlike a module that has a body, a library module with an input of another width
    // gives that width.
    let mut ir2 = WordIr::new();
    let c2 = ir2.add_library_module("wide_cell").unwrap();
    input(&mut ir2, c2, "A", 3);
    ir2.add_op(
        c2,
        OpSpec::LibraryOutput {
            name: "Y",
            width: 5,
            deps: &[],
        },
        None,
        None,
    )
    .unwrap();
    let t2 = ir2.add_module("top").unwrap();
    let a = input(&mut ir2, t2, "a", 3);
    let g2 = ir2
        .add_op(
            t2,
            OpSpec::Inst {
                callee: c2,
                name: "g",
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(ir2.value_width(val(&ir2, g2)), 5);
}

#[test]
fn library_flag_is_content() {
    let mut a = WordIr::new();
    a.add_library_module("m").unwrap();
    let mut b = WordIr::new();
    b.add_module("m").unwrap();
    assert!(!a.content_eq(&b));
    assert!(a.content_eq(&a.clone()));
}

#[test]
fn library_module_survives_checkpoint() {
    let ir = sample();
    let db = db_with(vec![Arc::new(ir.clone())], 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    assert!(got.content_eq(&ir));
    let lib: Vec<_> = got
        .modules()
        .into_iter()
        .filter(|m| got.is_library(*m))
        .collect();
    assert_eq!(lib.len(), 1);
    assert_eq!(got.module_name(lib[0]), "icg");
}

type LibEdit = fn(&mut WordIr, u32, u32);

#[test]
fn word_load_rejects_bad_library_shapes() {
    // An output of a library module has no operand and one result; an output elsewhere has
    // one operand and no result.
    let mut base = WordIr::new();
    let c = icg(&mut base);
    let out = base.ops_of(c)[2].raw();
    let top = base.add_module("top").unwrap();
    let a = input(&mut base, top, "a", 1);
    base.add_op(
        top,
        OpSpec::Output {
            name: "y",
            value: a,
        },
        None,
        None,
    )
    .unwrap();
    let y = base.op_count() - 1;
    let cases: [(LibEdit, &str); 3] = [
        (|ir, out, _| ir.ops_args.set(out, [0, 999]), "word.ops.args"),
        (
            |ir, out, _| ir.ops_results.set(out, [2, 0]),
            "word.ops.results",
        ),
        (|ir, _, y| ir.ops_args.set(y, [0, 0]), "word.ops.args"),
    ];
    for (edit, section) in cases {
        let mut ir = base.clone();
        edit(&mut ir, out, y);
        let db = db_with(vec![Arc::new(ir)], 1);
        let dir = tempfile::tempdir().unwrap();
        let w = write_db(&db, &dir.path().join("a"));
        let d = Diagnostic::from(read_owned(&w.file, &registry()).unwrap_err());
        assert_eq!(d.code().as_str(), "DB0106", "{section}");
        assert!(d.message.contains(section), "{section}: {}", d.message);
    }
}

pub(crate) fn registry() -> SectionRegistry {
    let mut r = SectionRegistry::core();
    r.register(&WORD).unwrap();
    r.register(&WORD_GOLDEN).unwrap();
    r
}

pub(crate) fn db_with(values: Vec<Arc<dyn Extension>>, regions: u32) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..regions {
        t.add_dp_region(&format!("r{i}"));
    }
    for v in values {
        t.set_extension(v).unwrap();
    }
    let _ = t.commit("word");
    db
}

pub(crate) fn write_db(db: &Db, path: &std::path::Path) -> craft_db::checkpoint::Written {
    write(db, CheckpointHash::root(b"word"), "t", FactSet::new(), path).unwrap()
}

#[test]
fn word_checkpoint_round_trip() {
    let ir = sample();
    let golden = ir.golden();
    assert_eq!(golden.role(), Role::Golden);
    assert_eq!(ir.role(), Role::Working);
    let db = db_with(vec![Arc::new(ir.clone()), Arc::new(golden.clone())], 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    let got_golden = snap.design.ext::<WordIr>(&WORD_GOLDEN).unwrap();
    assert!(got.content_eq(&ir));
    assert!(got_golden.content_eq(&golden));
    assert!(!got.content_eq(&golden));
    assert_eq!(got_golden.role(), Role::Golden);
    assert_eq!(
        got.const_bits(OpId::new(9)),
        Bits::from_words(70, &[0xdead_beef, 7, 0x3f]).unwrap()
    );
    assert_eq!(got.modules().len(), 3);
    assert_eq!(
        got.op_span(OpId::new(11)).map(|s| (s.file, s.start)),
        Some(("top.v", 0))
    );

    let w2 = write_db(&loaded, &dir.path().join("b"));
    assert_eq!(w.manifest_hash, w2.manifest_hash);
    assert_eq!(
        std::fs::read(dir.path().join("a")).unwrap(),
        std::fs::read(dir.path().join("b")).unwrap()
    );
}

#[test]
fn word_edit_shares_unchanged_chunks() {
    let mut old = WordIr::new();
    let m = old.add_module("top").unwrap();
    let a = input(&mut old, m, "a", 8);
    for _ in 0..70_000 {
        nary(&mut old, m, OpKind::Not, &[a]).unwrap();
    }
    let mut new = old.clone();
    new.set_arg(OpId::new(69_999), 0, val(&new, OpId::new(1)))
        .unwrap();
    assert!(new.ops_kind.shares_chunk_with(&old.ops_kind, 0));
    assert!(new.ops_kind.shares_chunk_with(&old.ops_kind, 1));
    assert!(new.args_value.shares_chunk_with(&old.args_value, 0));
    assert!(!new.args_value.shares_chunk_with(&old.args_value, 1));
    assert_eq!(new.op_args(OpId::new(69_999)), [val(&new, OpId::new(1))]);
    assert_eq!(old.op_args(OpId::new(69_999)), [a]);
}

/// A working value whose sections are replaced by hand, to write files that a builder
/// cannot make.
#[derive(Debug)]
struct Crafted {
    inner: WordIr,
    section: &'static str,
    kind: ElemKind,
    bytes: Vec<u8>,
}

impl Extension for Crafted {
    fn def(&self) -> &'static craft_db::ExtensionDef {
        self.inner.def()
    }

    fn sections(
        &self,
    ) -> Result<Vec<craft_db::checkpoint::RawSection<'_>>, craft_db::checkpoint::CheckpointError>
    {
        let mut secs = self.inner.sections()?;
        for s in &mut secs {
            if s.name == self.section {
                assert_eq!(s.kind, self.kind);
                s.rows = (self.bytes.len() / self.kind.size()) as u64;
                let bytes = self.bytes.clone();
                s.chunk = Box::new(move |i| if i == 0 { bytes.clone() } else { Vec::new() });
            }
        }
        Ok(secs)
    }

    fn content_eq(&self, _other: &dyn Extension) -> bool {
        false
    }

    fn dp_region_modules(&self, region: DpRegionId) -> Vec<u32> {
        self.inner.dp_region_modules(region)
    }

    fn dp_region_tag_end(&self) -> u32 {
        self.inner.dp_region_tag_end()
    }

    fn retag(&self, _from: DpRegionId, _to: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }
}

fn u32s(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn load_error(ir: WordIr, section: &'static str, kind: ElemKind, bytes: Vec<u8>) -> Diagnostic {
    let c = Crafted {
        inner: ir,
        section,
        kind,
        bytes,
    };
    let db = db_with(vec![Arc::new(c)], 1);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    Diagnostic::from(read_owned(&w.file, &registry()).unwrap_err())
}

fn small() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    nary(&mut ir, m, OpKind::Not, &[a]).unwrap();
    nary(&mut ir, m, OpKind::Neg, &[a]).unwrap();
    ir
}

#[test]
fn word_load_rejects_bad_codes() {
    let ir = small();
    assert_eq!(ir.op_count(), 3);
    let cases: [(&'static str, ElemKind, Vec<u8>); 13] = [
        ("word.ops.kind", ElemKind::U8, vec![1, 0, 23]),
        ("word.ops.kind", ElemKind::U8, vec![1, 6, 23]),
        (
            "word.ops.args",
            ElemKind::U32x2,
            u32s(&[0, 0, 0, 1, 1, 999]),
        ),
        (
            "word.ops.args",
            ElemKind::U32x2,
            u32s(&[0, 0, u32::MAX, 2, 1, 1]),
        ),
        ("word.values.op", ElemKind::U32, u32s(&[0, 1, 999])),
        ("word.args.value", ElemKind::U32, u32s(&[0, 77])),
        ("word.ops.module", ElemKind::U32, u32s(&[0, 0, 4])),
        (
            "word.ops.results",
            ElemKind::U32x2,
            u32s(&[0, 1, 1, 1, 2, 5]),
        ),
        ("word.ops.alive", ElemKind::U8, vec![1, 1, 2]),
        ("word.values.width", ElemKind::U32, u32s(&[8, 8, 0])),
        // An element width that does not divide the width of its array.
        ("word.values.elem", ElemKind::U32, u32s(&[0, 3, 0])),
        ("word.modules.name", ElemKind::U32, u32s(&[77])),
        (
            "word.ops.span_file",
            ElemKind::U32,
            u32s(&[u32::MAX, u32::MAX, 55]),
        ),
    ];
    for (section, kind, bytes) in cases {
        let d = load_error(ir.clone(), section, kind, bytes);
        assert_eq!(d.code().as_str(), "DB0106", "{section}");
        assert!(d.message.contains(section), "{section}: {}", d.message);
    }
    // A column of another length than its table.
    let d = load_error(ir.clone(), "word.ops.attr", ElemKind::U32x2, u32s(&[0, 0]));
    assert_eq!(d.code().as_str(), "DB0106");
}

#[test]
fn word_load_rejects_bad_constants() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    konst(&mut ir, m, 8, 3);
    // The pool range of the constant is past the pool, or its word count is wrong, or a
    // bit above the width is set.
    for (attr, pool) in [
        (u32s(&[5, 1]), u32s(&[3])),
        (u32s(&[0, 2]), u32s(&[3])),
        (u32s(&[0, 1]), u32s(&[0x100])),
    ] {
        let mut crafted = ir.clone();
        crafted.consts_words = {
            let mut c = craft_db::Column::new();
            for w in pool.chunks(4) {
                c.push(u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
            }
            c
        };
        let d = load_error(crafted, "word.ops.attr", ElemKind::U32x2, attr);
        assert_eq!(d.code().as_str(), "DB0106");
    }
}

/// A Word IR that hides its tags from `Txn::set_extension`, to write a file with a bad tag.
#[derive(Debug)]
struct Unchecked(WordIr);

impl Extension for Unchecked {
    fn def(&self) -> &'static craft_db::ExtensionDef {
        self.0.def()
    }

    fn sections(
        &self,
    ) -> Result<Vec<craft_db::checkpoint::RawSection<'_>>, craft_db::checkpoint::CheckpointError>
    {
        self.0.sections()
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        Extension::content_eq(&self.0, other)
    }

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    /// Always 0, on purpose: this wrapper exists to write a file with a bad tag for the loader
    /// test, so it must get past the range check of `Txn::set_extension`.
    fn dp_region_tag_end(&self) -> u32 {
        0
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }
}

#[test]
fn word_load_rejects_dp_region_out_of_range() {
    for golden in [false, true] {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        ir.add_op(
            m,
            OpSpec::Undef { width: 1 },
            Some(DpRegionId::new(9)),
            None,
        )
        .unwrap();
        let (inner, section) = if golden {
            (ir.golden(), "word.golden.ops.dp_region")
        } else {
            (ir, "word.ops.dp_region")
        };
        let value: Arc<dyn Extension> = Arc::new(Unchecked(inner));
        let db = db_with(vec![value], 1);
        let dir = tempfile::tempdir().unwrap();
        let w = write_db(&db, &dir.path().join("a"));
        let d = Diagnostic::from(read_owned(&w.file, &registry()).unwrap_err());
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains(section), "{}", d.message);
    }
    // A tag below the row count loads.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    ir.add_op(
        m,
        OpSpec::Undef { width: 1 },
        Some(DpRegionId::new(0)),
        None,
    )
    .unwrap();
    let db = db_with(vec![Arc::new(ir)], 1);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    assert!(read_owned(&w.file, &registry()).is_ok());
}

#[test]
fn retag_changes_working_not_golden() {
    let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = ir
        .add_op(m, OpSpec::Undef { width: 1 }, Some(r0), None)
        .unwrap();
    let b = ir
        .add_op(m, OpSpec::Undef { width: 1 }, Some(r1), None)
        .unwrap();
    let c = ir
        .add_op(m, OpSpec::Undef { width: 1 }, None, None)
        .unwrap();
    let golden = ir.golden();

    let cleared = ir.retag(r0, None).unwrap();
    let cleared = cleared.downcast_ref::<WordIr>().unwrap();
    assert_eq!(cleared.op_dp_region(a), None);
    assert_eq!(cleared.op_dp_region(b), Some(r1));
    // The old value is unchanged.
    assert_eq!(ir.op_dp_region(a), Some(r0));

    let merged = ir.retag(r0, Some(r1)).unwrap();
    let merged = merged.downcast_ref::<WordIr>().unwrap();
    assert_eq!(merged.op_dp_region(a), Some(r1));
    assert_eq!(merged.op_dp_region(b), Some(r1));
    assert_eq!(merged.op_dp_region(c), None);
    assert_eq!(merged.role(), Role::Working);

    assert!(golden.retag(r0, None).is_none());
    assert!(golden.retag(r0, Some(r1)).is_none());
    assert_eq!(golden.op_dp_region(a), Some(r0));
    assert!(ir.retag(DpRegionId::new(5), None).is_none());
    assert!(ir.retag(DpRegionId::new(5), Some(r0)).is_none());
}

#[test]
fn word_sections_match_def() {
    let ir = sample();
    for (value, def) in [(ir.clone(), &WORD), (ir.golden(), &WORD_GOLDEN)] {
        assert_eq!(value.def().name, def.name);
        let secs = value.sections().unwrap();
        assert_eq!(secs.len(), def.sections.len());
        for (s, d) in secs.iter().zip(def.sections) {
            assert_eq!((s.name, s.kind), (d.name, d.kind));
        }
        let names: Vec<&str> = def.sections.iter().map(|s| s.name).collect();
        assert!(names.is_sorted());
    }
    assert_eq!(WORD.name, "word");
    assert_eq!(WORD_GOLDEN.name, "word.golden");
    assert_eq!(WORD.sections.len(), 29);
    for s in WORD_GOLDEN.sections {
        assert!(s.name.starts_with("word.golden."), "{}", s.name);
    }
    for s in WORD.sections {
        assert!(s.name.starts_with("word."), "{}", s.name);
        assert!(!s.name.starts_with("word.golden."), "{}", s.name);
    }
    // The golden definition lists the same sections under its own prefix.
    let tail = |name: &str, prefix: &str| name.strip_prefix(prefix).unwrap().to_owned();
    let a: Vec<_> = WORD
        .sections
        .iter()
        .map(|s| (tail(s.name, "word."), s.kind))
        .collect();
    let b: Vec<_> = WORD_GOLDEN
        .sections
        .iter()
        .map(|s| (tail(s.name, "word.golden."), s.kind))
        .collect();
    assert_eq!(a, b);
    // Both register, and a pool is a pair.
    let _ = registry();
}

#[test]
fn content_eq_compares_content() {
    let a = sample();
    let b = sample();
    assert!(a.content_eq(&b));
    let mut c = sample();
    c.add_module("extra").unwrap();
    assert!(!a.content_eq(&c));
    let mut d = sample();
    d.clear_dp_region(DpRegionId::new(0));
    assert!(!a.content_eq(&d));
    assert!(!a.content_eq(&a.golden()));
}

#[test]
fn operands_must_be_in_the_same_module() {
    let mut ir = WordIr::new();
    let m1 = ir.add_module("a").unwrap();
    let m2 = ir.add_module("b").unwrap();
    let a = input(&mut ir, m1, "x", 8);
    let b = input(&mut ir, m2, "y", 8);
    assert_eq!(code(nary(&mut ir, m2, OpKind::Not, &[a])), "WRD0103");
    let r = ir.add_op(
        m2,
        OpSpec::Output {
            name: "o",
            value: a,
        },
        None,
        None,
    );
    assert_eq!(code(r), "WRD0103");
    let r = ir.add_op(
        m2,
        OpSpec::Inst {
            callee: m1,
            name: "u",
            args: &[a],
        },
        None,
        None,
    );
    assert_eq!(code(r), "WRD0103");
    // The same call with a value of the module works.
    let r = ir.add_op(
        m2,
        OpSpec::Inst {
            callee: m1,
            name: "u",
            args: &[b],
        },
        None,
        None,
    );
    assert!(r.is_ok());
    let u = nary(&mut ir, m2, OpKind::Not, &[b]).unwrap();
    assert_eq!(code(ir.set_arg(u, 0, a)), "WRD0103");
    assert_eq!(code(ir.replace_uses(b, a)), "WRD0103");
    assert_eq!(ir.op_args(u), [b]);
}

#[test]
fn golden_cannot_be_edited() {
    let ir = sample();
    let mut g = ir.golden();
    let m = g.modules()[0];
    let v = ValueId::new(0);
    let before = g.clone();
    assert_eq!(code(g.add_module("x")), "WRD0003");
    assert_eq!(
        code(g.add_op(m, OpSpec::Undef { width: 1 }, None, None)),
        "WRD0003"
    );
    assert_eq!(code(g.set_arg(OpId::new(2), 0, v)), "WRD0003");
    assert_eq!(code(g.replace_uses(v, v)), "WRD0003");
    assert_eq!(code(g.kill_op(OpId::new(3))), "WRD0003");
    assert_eq!(g.clear_dp_region(DpRegionId::new(0)), 0);
    assert_eq!(g.merge_dp_region(DpRegionId::new(1), DpRegionId::new(0)), 0);
    assert!(g.content_eq(&before));
    assert_eq!(g.op_dp_region(OpId::new(11)), Some(DpRegionId::new(0)));
}

#[test]
fn clone_shares_derived_tables() {
    let ir = sample();
    let mut copy = ir.clone();
    assert!(Arc::ptr_eq(&ir.intern, &copy.intern));
    assert!(Arc::ptr_eq(&ir.ports, &copy.ports));
    let m = copy.modules()[0];
    input(&mut copy, m, "fresh", 2);
    assert!(!Arc::ptr_eq(&ir.intern, &copy.intern));
    assert!(!Arc::ptr_eq(&ir.ports, &copy.ports));
}

type Edit = fn(&mut WordIr);

#[test]
fn word_load_rejects_bad_shapes() {
    let mut base = WordIr::new();
    let m = base.add_module("top").unwrap();
    let a = input(&mut base, m, "a", 8);
    let b = input(&mut base, m, "b", 8);
    let add = nary(&mut base, m, OpKind::Add, &[a, b]).unwrap();
    let add = val(&base, add);
    base.add_op(
        m,
        OpSpec::Icmp {
            pred: Pred::Eq,
            a,
            b,
        },
        None,
        None,
    )
    .unwrap();
    base.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: add,
        },
        None,
        None,
    )
    .unwrap();
    // Ops: a 0, b 1, add 2, icmp 3, output 4. Values: 0 to 3.
    let cases: [(Edit, &str); 6] = [
        (|ir| ir.ops_results.set(0, [0, 0]), "word.ops.results"),
        (|ir| ir.ops_results.set(4, [3, 1]), "word.ops.results"),
        (|ir| ir.ops_results.set(2, [2, 2]), "word.ops.results"),
        (|ir| ir.ops_args.set(4, [0, 2]), "word.ops.args"),
        (|ir| ir.ops_args.set(4, [0, 0]), "word.ops.args"),
        (|ir| ir.ops_attr.set(3, [99, 0]), "word.ops.attr"),
    ];
    for (edit, section) in cases {
        let mut ir = base.clone();
        edit(&mut ir);
        let db = db_with(vec![Arc::new(ir)], 1);
        let dir = tempfile::tempdir().unwrap();
        let w = write_db(&db, &dir.path().join("a"));
        let d = Diagnostic::from(read_owned(&w.file, &registry()).unwrap_err());
        assert_eq!(d.code().as_str(), "DB0106", "{section}");
        assert!(d.message.contains(section), "{section}: {}", d.message);
    }
}

#[test]
fn loaded_value_survives_edits() {
    let db = db_with(vec![Arc::new(sample())], 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let mut ir = snap.design.ext::<WordIr>(&WORD).unwrap().clone();
    for v in 0..ir.value_count() {
        let v = ValueId::new(v);
        let _ = (ir.value_width(v), ir.value_op(v));
    }
    for o in 0..ir.op_count() {
        let op = OpId::new(o);
        let _ = (
            ir.op_args(op),
            ir.op_results(op),
            ir.op_attr(op),
            ir.op_span(op),
        );
        if ir.op_kind(op) == OpKind::Const {
            let _ = ir.const_bits(op);
        }
    }
    let (leaf, top) = (ir.modules()[0], ir.modules()[1]);
    let d = input(&mut ir, top, "d2", 8);
    let inst = ir.add_op(
        top,
        OpSpec::Inst {
            callee: leaf,
            name: "u1",
            args: &[d, d],
        },
        None,
        None,
    );
    assert_eq!(ir.op_results(inst.unwrap()).len(), 1);
    // The ports of top are clk, en, rst, d and d2; the next input is number 5.
    let late_value = input(&mut ir, top, "late", 4);
    let late = ir.value_op(late_value);
    assert_eq!(ir.op_attr(late)[1], 5);
}

#[test]
fn merge_refuses_regions_in_different_word_modules() {
    let dc = OpSpec::Undef { width: 1 };
    let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
    let mut ir = WordIr::new();
    let (m0, m1) = (ir.add_module("a").unwrap(), ir.add_module("b").unwrap());
    ir.add_op(m0, dc, Some(r0), None).unwrap();
    ir.add_op(m1, dc, Some(r1), None).unwrap();
    // No netlist instance carries a tag, so only the Word IR can refuse.
    let mut db = db_with(vec![Arc::new(ir.clone()), Arc::new(ir.golden())], 2);
    let before = db.snapshot().design;
    let mut t = db.begin();
    let diag = Diagnostic::from(t.merge_dp_regions(r0, r1).unwrap_err());
    assert_eq!(diag.code().as_str(), "DB0019");
    assert_eq!(
        diag.message,
        "dp_region#1 cannot be merged into dp_region#0: their rows in the word lie in different modules"
    );
    assert!(
        before.content_eq(t.design()),
        "a refused merge changes nothing"
    );
    drop(t);

    // Two regions of one module merge, and the golden copy does not hold them back.
    let mut ok = WordIr::new();
    let m = ok.add_module("a").unwrap();
    ok.add_op(m, dc, Some(r0), None).unwrap();
    ok.add_op(m, dc, Some(r1), None).unwrap();
    let golden = ir.golden();
    let mut db = db_with(vec![Arc::new(ok), Arc::new(golden)], 2);
    let mut t = db.begin();
    t.merge_dp_regions(r0, r1).unwrap();
}

#[test]
fn set_extension_refuses_tags_outside_the_region_table() {
    let mut ir = WordIr::new();
    let m = ir.add_module("a").unwrap();
    ir.add_op(
        m,
        OpSpec::Undef { width: 1 },
        Some(DpRegionId::new(5)),
        None,
    )
    .unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    let diag = Diagnostic::from(t.set_extension(Arc::new(ir)).unwrap_err());
    assert_eq!(diag.code().as_str(), "DB0020");
    assert_eq!(
        diag.message,
        "extension \"word\" tags datapath regions below 6, but the region table has 0 rows"
    );
    assert!(!t.design().extensions.contains_key("word"));
}

#[test]
fn word_load_rejects_a_sequential_name_outside_the_pool() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let d = input(&mut ir, m, "d", 8);
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q[7:0]",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    // The untouched value loads and keeps the name.
    let db = db_with(vec![Arc::new(ir.clone())], 1);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    assert!(got.content_eq(&ir));
    assert_eq!(got.str(crate::StrId::new(got.op_attr(reg)[1])), "q[7:0]");
    // A file of the layout before the names, which holds the string 0 where the name is, is
    // refused and not read with the module name as the name of the register.
    let mut old = ir.clone();
    old.ops_attr.set(reg.raw(), [0, 0]);
    let db = db_with(vec![Arc::new(old)], 1);
    let w = write_db(&db, &dir.path().join("old"));
    let d = Diagnostic::from(read_owned(&w.file, &registry()).unwrap_err());
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(
        d.message.contains("does not name the bits of the op"),
        "{}",
        d.message
    );
    // A name for another number of bits is refused too.
    let mut narrow = ir.clone();
    let name = narrow.intern("q[3:0]");
    narrow.ops_attr.set(reg.raw(), [0, name]);
    let db = db_with(vec![Arc::new(narrow)], 1);
    let w = write_db(&db, &dir.path().join("narrow"));
    assert!(read_owned(&w.file, &registry()).is_err());
    // A name that is not a string of the pool is malformed.
    ir.ops_attr.set(reg.raw(), [0, 9_999]);
    let db = db_with(vec![Arc::new(ir)], 1);
    let w = write_db(&db, &dir.path().join("b"));
    let d = Diagnostic::from(read_owned(&w.file, &registry()).unwrap_err());
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(d.message.contains("word.ops.attr"), "{}", d.message);
    assert!(
        d.message.contains("register, latch or clock gate"),
        "{}",
        d.message
    );
}

/// Adds a module of `n` chained `not` ops on one input and returns it with those ops.
fn chain_module(ir: &mut WordIr, name: &str, n: u32) -> (WModuleId, Vec<OpId>) {
    let m = ir.add_module(name).unwrap();
    let mut v = input(ir, m, "a", 8);
    let mut ops = Vec::new();
    for _ in 0..n {
        let o = nary(ir, m, OpKind::Not, &[v]).unwrap();
        v = val(ir, o);
        ops.push(o);
    }
    (m, ops)
}

/// The op rows that the edits of one module visit, in a design of `others` more modules.
fn module_edit_rows(others: u32) -> [u64; 5] {
    let mut ir = WordIr::new();
    for k in 0..others {
        chain_module(&mut ir, &format!("o{k}"), 10);
    }
    let (m, ops) = chain_module(&mut ir, "m", 10);
    ir.set_probes(crate::Probes::counting());
    let probe = ir.probes().rows.clone();
    let rows = || probe.get();
    let input_value = ValueId::new(ir.op_results(ir.ops_of(m)[0]).start);
    let mut out = [0; 5];
    let before = rows();
    assert_eq!(ir.ops_of(m).len(), 11);
    out[0] = rows() - before;
    let first = val(&ir, ops[0]);
    let before = rows();
    let map = BTreeMap::from([(first, input_value)]);
    assert_eq!(ir.replace_uses_map(&map).unwrap(), 1);
    out[1] = rows() - before;
    let before = rows();
    ir.replace_uses(val(&ir, ops[1]), input_value).unwrap();
    out[2] = rows() - before;
    let before = rows();
    ir.kill_ops(&ops[9..]).unwrap();
    out[3] = rows() - before;
    let before = rows();
    ir.kill_op(ops[8]).unwrap();
    out[4] = rows() - before;
    out
}

#[test]
fn module_edits_visit_only_the_module() {
    // The reads of the row columns do not depend on the other modules of the design, and
    // each edit reads at least the 11 rows of its module.
    let alone = module_edit_rows(0);
    assert_eq!(module_edit_rows(200), alone);
    assert!(alone.iter().all(|n| *n >= 11), "{alone:?}");
}

#[test]
fn a_clone_shares_the_op_lists_of_the_modules_it_does_not_edit() {
    let mut ir = WordIr::new();
    let (a, _) = chain_module(&mut ir, "a", 3);
    let (b, _) = chain_module(&mut ir, "b", 3);
    let golden = ir.golden();
    let (ai, bi) = (a.index(), b.index());
    let first = ValueId::new(ir.op_results(ir.ops_of(b)[0]).start);
    nary(&mut ir, b, OpKind::Not, &[first]).unwrap();
    // The list of module `a` is the one of the clone, the list of `b` was copied for the edit.
    assert!(Arc::ptr_eq(&ir.mod_ops[ai], &golden.mod_ops[ai]));
    assert!(!Arc::ptr_eq(&ir.mod_ops[bi], &golden.mod_ops[bi]));
    assert_eq!(golden.ops_of(b).len(), 4);
    assert_eq!(ir.ops_of(b).len(), 5);
}

#[test]
fn word_load_rejects_an_operand_of_another_module() {
    let mut ir = WordIr::new();
    let m0 = ir.add_module("a").unwrap();
    let a = input(&mut ir, m0, "a", 8);
    nary(&mut ir, m0, OpKind::Not, &[a]).unwrap();
    let m1 = ir.add_module("b").unwrap();
    input(&mut ir, m1, "x", 8);
    // The `not` (row 1) moves to module `b` and reads the input of module `a`.
    let d = load_error(ir, "word.ops.module", ElemKind::U32, u32s(&[0, 1, 1]));
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(d.message.contains("another module"), "{}", d.message);
    assert!(d.message.contains("word.args.value"), "{}", d.message);
}

#[test]
fn set_inout_vector_marks_one_bit_inouts_and_survives_the_checkpoint() {
    let mut ir = WordIr::new();
    let m = ir.add_module("m").unwrap();
    let pad = ir.add_inout(m, "pad", 1).unwrap();
    let bus = ir.add_inout(m, "bus", 4).unwrap();
    ir.set_inout_vector(m, pad).unwrap();
    let marks = |ir: &WordIr| -> Vec<(u32, bool)> {
        ir.inout_ports(ir.modules()[0])
            .iter()
            .map(|p| (p.width, p.vector))
            .collect()
    };
    assert_eq!(marks(&ir), [(1, true), (4, false)]);
    // A wide port is a vector already (`WRD0109`) and a missing port is `WRD0103`; nothing changes.
    let e = ir.set_inout_vector(m, bus).unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0109");
    assert!(e.message.contains("4 bits wide"), "{}", e.message);
    assert_eq!(
        ir.set_inout_vector(m, 9).unwrap_err().code().as_str(),
        "WRD0103"
    );
    assert_eq!(marks(&ir), [(1, true), (4, false)]);
    // The mark is not part of the width, and the checkpoint keeps both.
    let db = db_with(vec![Arc::new(ir.clone())], 1);
    let dir = tempfile::tempdir().unwrap();
    let wr = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&wr.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    assert_eq!(marks(got), [(1, true), (4, false)]);
}

#[test]
fn set_port_vector_marks_one_bit_ports_only() {
    let mut ir = WordIr::new();
    let m = ir.add_module("m").unwrap();
    let a = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "a",
                width: 1,
            },
            None,
            None,
        )
        .unwrap();
    let w = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "w",
                width: 4,
            },
            None,
            None,
        )
        .unwrap();
    let v = val(&ir, a);
    let o = ir
        .add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: v,
            },
            None,
            None,
        )
        .unwrap();
    assert!(!ir.port_is_vector(a));
    ir.set_port_vector(a).unwrap();
    ir.set_port_vector(o).unwrap();
    assert!(ir.port_is_vector(a) && ir.port_is_vector(o));
    assert!(!ir.port_is_vector(w));
    // The wide port is a vector already: the mark is refused and nothing changes.
    let before = ir.op_attr(w);
    let e = ir.set_port_vector(w).unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0109");
    assert!(e.message.contains("4 bits wide"), "{}", e.message);
    assert_eq!(ir.op_attr(w), before);
    // A killed op or an op that is no port is `WRD0103`.
    let c = konst(&mut ir, m, 1, 1);
    let e = ir
        .set_port_vector(OpId::new(ir.value_op(c).raw()))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0103");
    // The IR stays valid, the compaction and the checkpoint keep the mark.
    let report = crate::verify(
        &ir,
        &craft_db::tables::DpRegionTable::default(),
        &crate::VerifyOptions::structural(0),
    );
    assert!(report.diags.is_empty(), "{:?}", report.diags);
    let copy = ir.compacted().unwrap();
    assert!(copy.port_is_vector(OpId::new(0)) && copy.port_is_vector(OpId::new(2)));
    let db = db_with(vec![Arc::new(ir.clone())], 1);
    let dir = tempfile::tempdir().unwrap();
    let wr = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&wr.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    assert!(got.port_is_vector(a) && got.port_is_vector(o) && !got.port_is_vector(w));
}

#[test]
fn the_array_read_mark_is_set_only_on_a_onehot_mux_and_is_checked() {
    let mut ir = WordIr::new();
    let m = ir.add_module("m").unwrap();
    let port = |ir: &mut WordIr, name: &str, width: u32| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        val(ir, op)
    };
    let sel = port(&mut ir, "sel", 2);
    let a = port(&mut ir, "a", 4);
    let b = port(&mut ir, "b", 4);
    let op = ir
        .add_op(m, OpSpec::OnehotMux { sel, data: &[a, b] }, None, None)
        .unwrap();
    let input_op = ir.value_op(a);
    assert!(!ir.is_array_read(op));
    // Only a onehot_mux takes the mark.
    let e = ir.set_array_read(input_op).unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0103");
    assert!(!ir.is_array_read(input_op));
    ir.set_array_read(op).unwrap();
    assert!(ir.is_array_read(op));
    assert_eq!(ir.op_attr(op), [1, 0]);
    // Any other attribute of the op is refused by the verifier.
    let mut bad = ir.clone();
    bad.ops_attr.set(op.raw(), [2, 0]);
    let report = crate::verify(
        &bad,
        &craft_db::DpRegionTable::default(),
        &crate::VerifyOptions::structural(0),
    );
    assert!(
        report.diags.iter().any(|d| d.code().as_str() == "WRD0131"
            && d.message == "word.onehot_mux: the attribute words are 2 and 0, not 0 or 1 and 0"),
        "{:#?}",
        report.diags
    );
}

#[test]
fn changed_units_name_the_chunks_an_edit_wrote() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    for i in 0..70_000 {
        input(&mut ir, m, &format!("i{i}"), 1);
    }
    assert_eq!(ir.changed_units(&ir.clone()), Vec::<u32>::new());
    let named = |ir: &WordIr, since: &WordIr| -> Vec<(&'static str, usize)> {
        ir.changed_units(since)
            .into_iter()
            .map(|u| (crate::units::column_name(u), craft_db::unit_parts(u).1))
            .collect()
    };
    let since = ir.clone();
    let n = nary(&mut ir, m, OpKind::Not, &[a]).unwrap();
    // The op is a new row in the last chunk of the op columns; chunk 0 is shared.
    let units = named(&ir, &since);
    assert!(units.contains(&("ops_kind", 1)), "{units:?}");
    // The operand pool is a column of its own, with its own chunks: the new operand is in its
    // chunk 0. Every column of the op rows has only chunk 1.
    assert!(units.contains(&("args_value", 0)), "{units:?}");
    assert!(
        units
            .iter()
            .filter(|(c, _)| c.starts_with("ops_"))
            .all(|&(_, c)| c == 1),
        "{units:?}"
    );
    let since = ir.clone();
    ir.kill_op(n).unwrap();
    assert_eq!(named(&ir, &since), vec![("ops_alive", 1)]);
    assert_eq!(
        Extension::changed_units(&ir, &since),
        Some(ir.changed_units(&since))
    );
}

// ----- anchors -----

fn anchored() -> WordIr {
    let mut ir = sample();
    let top = ir.modules()[1];
    // The `undef` op of `top` and three more, one anchor of each form of a leaf.
    ir.set_op_anchor(OpId::new(10), Some(Anchor::source(7)))
        .unwrap();
    for a in [
        Anchor::source(8).with_leaf(Leaf::Pad(3)),
        Anchor::source(9).with_leaf(Leaf::High),
        Anchor::source(10).with_leaf(Leaf::Op),
    ] {
        let u = ir
            .add_op(top, OpSpec::Undef { width: 2 }, None, None)
            .unwrap();
        ir.set_op_anchor(u, Some(a)).unwrap();
    }
    ir
}

#[test]
fn an_op_has_no_anchor_until_one_is_set() {
    let ir = sample();
    assert!((0..ir.op_count()).all(|o| ir.op_anchor(OpId::new(o)).is_none()));
    let a = anchored();
    let first = ir.op_count();
    assert_eq!(a.op_anchor(OpId::new(10)), Some(Anchor::source(7)));
    assert_eq!(
        a.op_anchor(OpId::new(first)),
        Some(Anchor::source(8).with_leaf(Leaf::Pad(3)))
    );
    // Clearing it again.
    let mut b = a.clone();
    b.set_op_anchor(OpId::new(10), None).unwrap();
    assert_eq!(b.op_anchor(OpId::new(10)), None);
    // A different anchor is a different content.
    assert!(!a.content_eq(&b));
    assert!(a.content_eq(&a.clone()));
}

#[test]
fn an_anchor_is_set_on_a_live_working_op_only() {
    let mut ir = sample();
    let d = ir
        .set_op_anchor(OpId::new(9_999), Some(Anchor::source(1)))
        .unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0103");
    let mut golden = ir.golden();
    let d = golden
        .set_op_anchor(OpId::new(10), Some(Anchor::source(1)))
        .unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0003");
    // The golden copy keeps the anchors of the working value.
    let a = anchored();
    assert_eq!(a.golden().op_anchor(OpId::new(10)), Some(Anchor::source(7)));
}

#[test]
fn anchor_words_are_canonical_and_ordered_by_base_then_leaf() {
    let leaves = [
        None,
        Some(Leaf::High),
        Some(Leaf::Op),
        Some(Leaf::Pad(0)),
        Some(Leaf::Pad(41)),
        Some(Leaf::Pad(crate::undef::MAX_PAD)),
    ];
    for l in leaves {
        let a = Anchor { base: 5, leaf: l };
        assert_eq!(Anchor::from_words(a.words()), Some(a));
    }
    let mut sorted: Vec<Anchor> = leaves
        .iter()
        .map(|l| Anchor { base: 5, leaf: *l })
        .collect();
    sorted.push(Anchor::source(4));
    sorted.sort();
    assert_eq!(sorted[0], Anchor::source(4));
    assert_eq!(sorted[1], Anchor::source(5));
    assert_eq!(sorted[2].leaf, Some(Leaf::High));
    assert!(Anchor::words_valid(crate::undef::NONE_WORDS));
    // The absence has no leaf; a code past the last pad is no anchor.
    assert!(!Anchor::words_valid([u32::MAX, 1]));
    assert!(!Anchor::words_valid([3, u32::MAX]));
    assert_eq!(Anchor::source(3).to_string(), "3");
    assert_eq!(
        Anchor::source(3).with_leaf(Leaf::Pad(2)).to_string(),
        "3 pad 2"
    );
}

#[test]
fn word_checkpoint_round_trips_the_anchor_column() {
    let ir = anchored();
    let golden = ir.golden();
    let db = db_with(vec![Arc::new(ir.clone()), Arc::new(golden.clone())], 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    let got_golden = snap.design.ext::<WordIr>(&WORD_GOLDEN).unwrap();
    assert!(got.content_eq(&ir));
    assert!(got_golden.content_eq(&golden));
    for op in 0..ir.op_count() {
        let op = OpId::new(op);
        assert_eq!(got.op_anchor(op), ir.op_anchor(op), "{op}");
        assert_eq!(got_golden.op_anchor(op), ir.op_anchor(op), "{op}");
    }
    let w2 = write_db(&loaded, &dir.path().join("b"));
    assert_eq!(w.manifest_hash, w2.manifest_hash);
    // The section is in the file under its name.
    assert!(WORD.sections.iter().any(|s| s.name == "word.ops.anchor"));
    assert!(
        WORD_GOLDEN
            .sections
            .iter()
            .any(|s| s.name == "word.golden.ops.anchor")
    );
}

#[test]
fn word_load_rejects_a_bad_anchor_column() {
    let ir = small();
    assert_eq!(ir.op_count(), 3);
    let none = u32::MAX;
    for bytes in [
        // An absent anchor with a leaf.
        u32s(&[none, 0, none, 1, none, 0]),
        // A leaf code past the last padding op.
        u32s(&[none, 0, 3, u32::MAX, none, 0]),
        // A column of another length than its table.
        u32s(&[none, 0]),
    ] {
        let d = load_error(ir.clone(), "word.ops.anchor", ElemKind::U32x2, bytes);
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains("word.ops.anchor"), "{}", d.message);
    }
    // A good one loads.
    let good = u32s(&[none, 0, 5, 2, none, 0]);
    let c = Crafted {
        inner: ir,
        section: "word.ops.anchor",
        kind: ElemKind::U32x2,
        bytes: good,
    };
    let db = db_with(vec![Arc::new(c)], 1);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    assert_eq!(
        got.op_anchor(OpId::new(1)),
        Some(Anchor::source(5).with_leaf(Leaf::Op))
    );
}

#[test]
fn reorder_module_carries_the_anchor_of_each_op() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let u = ir
        .add_op(m, OpSpec::Undef { width: 4 }, None, None)
        .unwrap();
    let u2 = ir
        .add_op(m, OpSpec::Undef { width: 4 }, None, None)
        .unwrap();
    let uv = val(&ir, u);
    let not = nary(&mut ir, m, OpKind::Not, &[uv]).unwrap();
    let sum = nary(&mut ir, m, OpKind::Add, &[a, uv]).unwrap();
    ir.set_op_anchor(u, Some(Anchor::source(3).with_leaf(Leaf::Pad(1))))
        .unwrap();
    ir.set_op_anchor(u2, Some(Anchor::source(4))).unwrap();
    // The `add` before the `not`.
    let order: Vec<OpId> = [a_op(&ir, a), u, u2, sum, not].to_vec();
    ir.reorder_module(m, &order).unwrap();
    let live = ir.ops_of(m);
    let mut anchors: Vec<Option<Anchor>> = live
        .iter()
        .filter(|o| ir.op_kind(**o) == OpKind::Undef)
        .map(|o| ir.op_anchor(*o))
        .collect();
    anchors.sort();
    assert_eq!(
        anchors,
        [
            Some(Anchor::source(3).with_leaf(Leaf::Pad(1))),
            Some(Anchor::source(4))
        ]
    );
    let not_op = live
        .iter()
        .find(|o| ir.op_kind(**o) == OpKind::Not)
        .unwrap();
    assert_eq!(ir.op_anchor(*not_op), None);
    // The rows were rebuilt: the old undef ops are dead and the new ones have new ids.
    assert!(
        live.iter()
            .all(|o| o.raw() > u2.raw() || ir.op_kind(*o) == OpKind::Input)
    );
}

fn a_op(ir: &WordIr, v: ValueId) -> OpId {
    ir.value_op(v)
}

/// The rule of `kill_unread_among` before the worklist: rescan the module until the set stops
/// shrinking. The reference of the tests, which compare the killed sets.
fn kill_unread_rescan(ir: &mut WordIr, m: WModuleId, cands: &[OpId]) {
    let mut set: std::collections::BTreeSet<OpId> = cands.iter().copied().collect();
    loop {
        let mut read: std::collections::BTreeSet<ValueId> = std::collections::BTreeSet::new();
        for op in ir.ops_of(m) {
            if !set.contains(&op) {
                read.extend(ir.op_args(op));
            }
        }
        let before = set.len();
        set.retain(|op| !ir.op_results(*op).any(|v| read.contains(&ValueId::new(v))));
        if set.len() == before {
            break;
        }
    }
    let ops: Vec<OpId> = set.into_iter().collect();
    if !ops.is_empty() {
        ir.kill_ops(&ops).unwrap();
    }
}

/// A module with `m` live ops that no candidate reads, a chain of `l` candidates whose last op
/// a live op reads (kept, one round of the rescan for each link) and a chain of `l` candidates
/// that nothing reads (killed). Returns the candidates, the kept chain and the dead chain.
fn kill_chains(ir: &mut WordIr, m: u32, l: u32) -> (WModuleId, Vec<OpId>, Vec<OpId>, Vec<OpId>) {
    let md = ir.add_module("m").unwrap();
    let a = input(ir, md, "a", 8);
    let mut v = a;
    for _ in 0..m {
        let o = nary(ir, md, OpKind::Not, &[v]).unwrap();
        v = val(ir, o);
    }
    let mut kept = Vec::new();
    let mut v = a;
    for _ in 0..l {
        let o = nary(ir, md, OpKind::Not, &[v]).unwrap();
        v = val(ir, o);
        kept.push(o);
    }
    nary(ir, md, OpKind::Not, &[v]).unwrap();
    let mut dead = Vec::new();
    let mut v = a;
    for _ in 0..l {
        let o = nary(ir, md, OpKind::Not, &[v]).unwrap();
        v = val(ir, o);
        dead.push(o);
    }
    let mut cands: Vec<OpId> = kept.iter().chain(&dead).copied().collect();
    cands.reverse();
    (md, cands, kept, dead)
}

/// The op rows that one `kill_unread_among` visits for a module of `m` live ops and chains of `l`.
fn kill_unread_rows(m: u32, l: u32) -> u64 {
    let mut ir = WordIr::new();
    let (md, cands, kept, dead) = kill_chains(&mut ir, m, l);
    ir.set_probes(crate::Probes::counting());
    let probe = ir.probes().rows.clone();
    ir.kill_unread_among(md, cands).unwrap();
    assert!(kept.iter().all(|o| ir.is_alive(*o)));
    assert!(dead.iter().all(|o| !ir.is_alive(*o)));
    probe.get()
}

#[test]
fn kill_unread_among_costs_the_module_once_plus_the_candidates() {
    // The rescan reads the module once for each link of the kept chain: 3000 * 1000 rows here.
    let small = kill_unread_rows(1000, 500);
    let big = kill_unread_rows(2000, 1000);
    for (rows, size) in [(small, 2000), (big, 4000)] {
        assert!(rows <= 6 * size, "{rows} rows for {size} ops");
        assert!(rows >= size / 2, "{rows} rows for {size} ops");
    }
    // Doubling the module and the chains at most doubles the work (a margin for the constants).
    assert!(big <= small * 21 / 10, "{small} then {big}");
}

#[test]
fn kill_unread_among_agrees_with_the_rescan() {
    let mut ir = WordIr::new();
    let (md, cands, kept, dead) = kill_chains(&mut ir, 5, 7);
    let mut rescan = ir.clone();
    kill_unread_rescan(&mut rescan, md, &cands);
    ir.kill_unread_among(md, cands).unwrap();
    assert_eq!(ir.ops_of(md), rescan.ops_of(md));
    assert!(kept.iter().all(|o| ir.is_alive(*o)));
    assert!(dead.iter().all(|o| !ir.is_alive(*o)));
    // Repeated candidates and an empty list change nothing more.
    let before = ir.ops_of(md);
    ir.kill_unread_among(md, Vec::new()).unwrap();
    ir.kill_unread_among(md, kept.iter().chain(&kept).copied().collect())
        .unwrap();
    assert_eq!(ir.ops_of(md), before);
}

#[test]
fn kill_unread_among_keeps_what_state_or_a_non_candidate_reads() {
    let mut ir = WordIr::new();
    let md = ir.add_module("m").unwrap();
    let a = input(&mut ir, md, "a", 1);
    let n1 = nary(&mut ir, md, OpKind::Not, &[a]).unwrap();
    let v1 = val(&ir, n1);
    let n2 = nary(&mut ir, md, OpKind::Not, &[v1]).unwrap();
    let n3 = nary(&mut ir, md, OpKind::Not, &[a]).unwrap();
    // `n1` is read by the candidate `n2`, which a non-candidate reads; `n3` is unread.
    let v2 = val(&ir, n2);
    nary(&mut ir, md, OpKind::Not, &[v2]).unwrap();
    ir.kill_unread_among(md, vec![n3, n2, n1]).unwrap();
    assert!(ir.is_alive(n1) && ir.is_alive(n2));
    assert!(!ir.is_alive(n3));
    // A register reads its data: the register is no candidate, so the candidate stays.
    let clk = input(&mut ir, md, "clk", 1);
    let d = nary(&mut ir, md, OpKind::Not, &[a]).unwrap();
    let dv = val(&ir, d);
    let r = ir
        .add_op(
            md,
            OpSpec::Reg {
                name: "q",
                clk,
                d: dv,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    ir.kill_unread_among(md, vec![d]).unwrap();
    assert!(ir.is_alive(d) && ir.is_alive(r));
}

#[test]
fn kill_unread_among_kills_a_cycle_that_only_candidates_read() {
    let mut ir = WordIr::new();
    let md = ir.add_module("m").unwrap();
    let a = input(&mut ir, md, "a", 1);
    let n1 = nary(&mut ir, md, OpKind::Not, &[a]).unwrap();
    let v1 = val(&ir, n1);
    let n2 = nary(&mut ir, md, OpKind::Not, &[v1]).unwrap();
    ir.set_arg(n1, 0, val(&ir, n2)).unwrap();
    let live = nary(&mut ir, md, OpKind::Not, &[a]).unwrap();
    let mut rescan = ir.clone();
    kill_unread_rescan(&mut rescan, md, &[n1, n2]);
    ir.kill_unread_among(md, vec![n2, n1]).unwrap();
    assert!(!ir.is_alive(n1) && !ir.is_alive(n2) && ir.is_alive(live));
    assert_eq!(ir.ops_of(md), rescan.ops_of(md));
}

/// One op of a random module: its kind, two operands and whether it is a candidate.
type KillOp = (u8, usize, usize, bool);

/// A module of 1 bit ops in the order of `ops`: a `not`, an `add`, a register or an instance
/// with two results. Returns the module and the ops.
fn kill_module(ir: &mut WordIr, ops: &[KillOp]) -> (WModuleId, Vec<OpId>) {
    let callee = ir.add_module("callee").unwrap();
    let i = input(ir, callee, "i", 1);
    for name in ["o0", "o1"] {
        ir.add_op(callee, OpSpec::Output { name, value: i }, None, None)
            .unwrap();
    }
    let md = ir.add_module("m").unwrap();
    let clk = input(ir, md, "clk", 1);
    let mut values = vec![input(ir, md, "a", 1)];
    let mut made = Vec::new();
    for (k, &(kind, a, b, _)) in ops.iter().enumerate() {
        let (a, b) = (values[a % values.len()], values[b % values.len()]);
        let name = format!("n{k}");
        let op = match kind {
            0 => nary(ir, md, OpKind::Not, &[a]),
            1 => nary(ir, md, OpKind::Add, &[a, b]),
            2 => ir.add_op(
                md,
                OpSpec::Reg {
                    name: &name,
                    clk,
                    d: a,
                    en: None,
                    reset: None,
                },
                None,
                None,
            ),
            _ => ir.add_op(
                md,
                OpSpec::Inst {
                    callee,
                    name: &name,
                    args: &[a],
                },
                None,
                None,
            ),
        }
        .unwrap();
        values.extend(ir.op_results(op).map(ValueId::new));
        made.push(op);
    }
    (md, made)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// The worklist kills the ops that the rescan kills, on ops with several results, loops,
    /// registers that read themselves, dead readers and repeated candidates.
    #[test]
    fn kill_unread_among_agrees_with_the_rescan_on_random_modules(
        ops in proptest::collection::vec((0u8..4, 0usize..64, 0usize..64, any::<bool>()), 1..40),
        back in proptest::collection::vec((0usize..64, 0usize..64), 0..12),
        own in proptest::collection::vec(0usize..64, 0..4),
        kill in proptest::collection::vec(0usize..64, 0..6),
    ) {
        let mut ir = WordIr::new();
        let (md, made) = kill_module(&mut ir, &ops);
        let n = made.len();
        // An operand from anywhere in the module, so that ops form loops, and one of the op itself.
        let edges = back.iter().copied().chain(own.iter().map(|&o| (o, o)));
        for (reader, driver) in edges {
            let (reader, driver) = (made[reader % n], made[driver % n]);
            // The last operand: the data of a register, not its clock.
            let slot = u32::try_from(ir.op_args(reader).len() - 1).unwrap();
            let v = ValueId::new(ir.op_results(driver).end - 1);
            ir.set_arg(reader, slot, v).unwrap();
        }
        // An op that is no candidate and that nothing reads may be dead before the call: what it
        // read is not read by it any more.
        for k in kill {
            if !ops[k % n].3 && ir.is_alive(made[k % n]) {
                let _ = ir.kill_op(made[k % n]);
            }
        }
        let mut cands: Vec<OpId> = made
            .iter()
            .zip(&ops)
            .filter(|(_, o)| o.3)
            .map(|(op, _)| *op)
            .collect();
        cands.reverse();
        cands.extend_from_within(..cands.len() / 2);
        let mut rescan = ir.clone();
        kill_unread_rescan(&mut rescan, md, &cands);
        ir.kill_unread_among(md, cands).unwrap();
        prop_assert_eq!(ir.ops_of(md), rescan.ops_of(md));
    }
}

#[test]
fn clear_dp_regions_batch_matches_single_clear_and_skips_golden() {
    let mut ir = WordIr::new();
    let md = ir.add_module("m").unwrap();
    let a = input(&mut ir, md, "a", 4);
    let rs: Vec<_> = (0..12).map(craft_core::id::DpRegionId::new).collect();
    let mut ops = Vec::new();
    for &r in &rs {
        let op = ir
            .add_op(
                md,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[a],
                },
                Some(r),
                None,
            )
            .unwrap();
        ops.push(op);
    }
    // Compare <=8 (linear lookup) against single-region clears.
    let small_batch = [rs[3], rs[5], craft_core::id::DpRegionId::new(77)];
    let (small_cleared, small_hits) = ir.clear_dp_regions_batch(&small_batch);
    let small_cleared = small_cleared.expect("ops matched");
    assert_eq!(small_hits, vec![true, true, false]);
    let mut small_expected = ir.clone();
    for &r in &small_batch {
        small_expected.clear_dp_region(r);
    }
    assert!(small_cleared.content_eq(&small_expected));

    // Compare >8 (HashMap lookup) against single-region clears.
    let batch = [
        rs[1],
        rs[4],
        craft_core::id::DpRegionId::new(77),
        rs[6],
        rs[8],
        rs[9],
        rs[10],
        rs[11],
        rs[2],
    ];
    let (cleared, hits) = small_cleared.clear_dp_regions_batch(&batch);
    let cleared = cleared.expect("ops matched");
    assert_eq!(
        hits,
        vec![true, true, false, true, true, true, true, true, true]
    );
    let mut expected = small_expected;
    for &r in &batch {
        expected.clear_dp_region(r);
    }
    assert!(cleared.content_eq(&expected));
    assert_eq!(cleared.op_dp_region(ops[0]), Some(rs[0]));

    let gold = ir.golden();
    let (g_cleared, g_hits) = gold.clear_dp_regions_batch(&batch);
    assert!(g_cleared.is_none());
    assert_eq!(g_hits, vec![false; batch.len()]);
}
