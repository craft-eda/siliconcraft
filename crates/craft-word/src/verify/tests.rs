//! Tests of the verifier.

#![allow(
    clippy::many_single_char_names,
    reason = "operands are named a, b, d, m"
)]

use std::sync::Arc;

use craft_api::diag::Severity;
use craft_api::knob::{KnobClass, KnobValue, Knobs};
use craft_core::id::DpRegionId;
use craft_db::Db;
use craft_db::tables::DpRegionTable;
use proptest::prelude::*;

use super::{OneHot, OneHotProver, Report, StructuralProver, VerifyOptions, verify};
use crate::{
    Bits, OpId, OpKind, OpSpec, Pred, Reset, ResetKind, ValueId, WModuleId, WORD, WORD_GOLDEN,
    WordIr, WordKnobs,
};

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    val(ir, op)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, v: ValueId) -> OpId {
    ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
        .unwrap()
}

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let b = Bits::from_u64(width, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&b), None, None).unwrap();
    val(ir, op)
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> OpId {
    ir.add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap()
}

fn table(regions: u32) -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..regions {
        t.add_dp_region(&format!("r{i}"));
    }
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

fn run(ir: &WordIr, regions: &DpRegionTable) -> Report {
    verify(ir, regions, &VerifyOptions::structural(1000))
}

fn codes(r: &Report) -> Vec<String> {
    r.diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn ok(ir: &WordIr) -> Report {
    let r = run(ir, &table(0));
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    r
}

/// Asserts an error of `code` about `op` whose message contains `text`.
fn bad(ir: &WordIr, code: &str, op: OpId, text: &str) {
    let r = run(ir, &table(0));
    assert!(!r.is_ok(), "{:?}", r.diags);
    expect(&r, code, op, text);
}

fn expect(r: &Report, code: &str, op: OpId, text: &str) {
    let found = r.diags.iter().any(|d| {
        d.code().as_str() == code && d.payload["op"] == op.raw() && d.message.contains(text)
    });
    assert!(
        found,
        "want {code} on {op} with {text:?}, got {:?}",
        r.diags
            .iter()
            .map(|d| (
                d.code().as_str(),
                d.payload["op"].clone(),
                d.message.clone()
            ))
            .collect::<Vec<_>>()
    );
}

fn count(r: &Report, code: &str) -> usize {
    r.diags.iter().filter(|d| d.code().as_str() == code).count()
}

/// The index in the operand pool of operand `i` of `op`.
fn slot(ir: &WordIr, op: OpId, i: u32) -> u32 {
    ir.ops_args.get(op.raw())[0] + i
}

#[test]
fn width_mismatch_is_wrd0101() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let c = input(&mut ir, m, "c", 4);
    let add = nary(&mut ir, m, OpKind::Add, &[a, b]);
    ok(&ir);
    ir.args_value.set(slot(&ir, add, 1), c.raw());
    bad(&ir, "WRD0101", add, "operand widths [8, 4], result width 8");
}

#[test]
fn operand_count_is_wrd0102() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let mul = nary(&mut ir, m, OpKind::Mul, &[a, b]);
    ok(&ir);
    // A third operand: the pool entry after the op's range belongs to the next op, so
    // widen the range of the last op only.
    let [start, _] = *ir.ops_args.get(mul.raw());
    ir.args_value.push(a.raw());
    ir.ops_args.set(mul.raw(), [start, 3]);
    bad(&ir, "WRD0102", mul, "word.mul takes exactly 2 operands");
}

#[test]
fn dead_operand_is_wrd0103() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let n = nary(&mut ir, m, OpKind::Not, &[a]);
    let nv = val(&ir, n);
    let out = output(&mut ir, m, "y", nv);
    ok(&ir);
    ir.ops_alive.set(n.raw(), false);
    bad(&ir, "WRD0103", out, "belongs to a missing or killed op");
}

#[test]
fn operand_of_another_module_is_wrd0103() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let n = ir.add_module("other").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, n, "b", 8);
    let not = nary(&mut ir, m, OpKind::Not, &[a]);
    ok(&ir);
    ir.args_value.set(slot(&ir, not, 0), b.raw());
    bad(&ir, "WRD0103", not, "belongs to wmod#1, not to wmod#0");
}

#[test]
fn duplicate_output_port_is_wrd0105() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    output(&mut ir, m, "y", a);
    ok(&ir);
    let second = output(&mut ir, m, "y", a);
    bad(&ir, "WRD0105", second, "port name \"y\"");
}

#[test]
fn duplicate_input_port_is_wrd0105() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let first = input(&mut ir, m, "a", 8);
    let second = input(&mut ir, m, "a", 4);
    let (first, second) = (ir.value_op(first), ir.value_op(second));
    bad(
        &ir,
        "WRD0105",
        second,
        &format!("already the name of {first}"),
    );
}

#[test]
fn two_drivers_is_wrd0113() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    ok(&ir);
    let (oa, ob) = (ir.value_op(a), ir.value_op(b));
    // The value of `b` claims `a`'s op as its driver.
    ir.values_op.set(b.raw(), oa.raw());
    bad(&ir, "WRD0113", ob, &format!("but its op is {oa}"));
}

#[test]
fn value_without_driver_is_wrd0113() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    // The op makes no result any more, while its value still names it.
    let op = ir.value_op(a);
    ir.ops_results.set(op.raw(), [a.raw(), 0]);
    bad(&ir, "WRD0113", op, "in the results of 0 live ops");
    bad(&ir, "WRD0116", op, "word.input has 0 results, not 1");
}

#[test]
fn duplicate_module_name_is_wrd0112() {
    let mut ir = WordIr::new();
    ir.add_module("top").unwrap();
    ok(&ir);
    ir.add_module("top").unwrap();
    let r = run(&ir, &table(0));
    assert!(!r.is_ok());
    let d = r
        .diags
        .iter()
        .find(|d| d.code().as_str() == "WRD0112")
        .unwrap();
    assert_eq!(d.payload["module"], "top");
    assert!(
        d.message.contains("wmod#1 has the name \"top\" of wmod#0"),
        "{}",
        d.message
    );
}

#[test]
fn dead_module_name_may_repeat() {
    let mut ir = WordIr::new();
    ir.add_module("top").unwrap();
    let d = ir.add_module("top").unwrap();
    ir.modules_alive.set(d.raw(), false);
    ok(&ir);
}

#[test]
fn recursive_hierarchy_is_wrd0114() {
    let mut ir = WordIr::new();
    let e = ir.add_module("e").unwrap();
    let a = ir.add_module("a").unwrap();
    let b = ir.add_module("b").unwrap();
    let ia = ir
        .add_op(
            a,
            OpSpec::Inst {
                callee: e,
                name: "ia",
                args: &[],
            },
            None,
            None,
        )
        .unwrap();
    let ib = ir
        .add_op(
            b,
            OpSpec::Inst {
                callee: a,
                name: "ib",
                args: &[],
            },
            None,
            None,
        )
        .unwrap();
    ok(&ir);
    // `a` now instantiates `b`, which instantiates `a`.
    ir.ops_attr.set(ia.raw(), [b.raw(), ir.op_attr(ia)[1]]);
    let r = run(&ir, &table(0));
    assert_eq!(count(&r, "WRD0114"), 1, "{:?}", codes(&r));
    assert_eq!(count(&r, "WRD0106"), 0);
    expect(&r, "WRD0114", ib, "recursive hierarchy: a -> b -> a");
}

#[test]
fn self_instance_is_wrd0114() {
    let mut ir = WordIr::new();
    let e = ir.add_module("e").unwrap();
    let a = ir.add_module("a").unwrap();
    let i = ir
        .add_op(
            a,
            OpSpec::Inst {
                callee: e,
                name: "i",
                args: &[],
            },
            None,
            None,
        )
        .unwrap();
    ir.ops_attr.set(i.raw(), [a.raw(), ir.op_attr(i)[1]]);
    bad(&ir, "WRD0114", i, "recursive hierarchy: a -> a");
}

#[test]
fn instance_mismatch_is_wrd0106() {
    let mut ir = WordIr::new();
    let c = ir.add_module("c").unwrap();
    let ca = input(&mut ir, c, "a", 8);
    output(&mut ir, c, "y", ca);
    let m = ir.add_module("top").unwrap();
    let x = input(&mut ir, m, "x", 8);
    let i = ir
        .add_op(
            m,
            OpSpec::Inst {
                callee: c,
                name: "i",
                args: &[x],
            },
            None,
            None,
        )
        .unwrap();
    ok(&ir);
    // The callee input is now 4 bits wide.
    assert_eq!(ir.value_width(ca), 8);
    ir.values_width.set(ca.raw(), 4);
    let r = run(&ir, &table(0));
    expect(
        &r,
        "WRD0106",
        i,
        "argument 0 has width 8, the input of c has width 4",
    );
    expect(
        &r,
        "WRD0106",
        i,
        "result 0 has width 8, the output of c has width 4",
    );
    ir.values_width.set(ca.raw(), 8);
    // One argument too many.
    let [start, _] = *ir.ops_args.get(i.raw());
    ir.args_value.push(x.raw());
    ir.ops_args.set(i.raw(), [start, 2]);
    bad(&ir, "WRD0106", i, "has 2 arguments, c has 1 inputs");
    ir.ops_args.set(i.raw(), [start, 1]);
    // One result too many.
    let [first, _] = *ir.ops_results.get(i.raw());
    ir.ops_results.set(i.raw(), [first, 2]);
    bad(&ir, "WRD0106", i, "has 2 results, c has 1 outputs");
    ir.ops_results.set(i.raw(), [first, 1]);
    ok(&ir);
    // A dead callee.
    ir.modules_alive.set(c.raw(), false);
    bad(&ir, "WRD0106", i, "is not live");
}

#[test]
fn async_reset_value_not_const_is_wrd0109() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let d = input(&mut ir, m, "d", 8);
    let other = input(&mut ir, m, "other", 8);
    let c = konst(&mut ir, m, 8, 3);
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "r1[7:0]",
                clk,
                d,
                en: None,
                reset: Some(Reset {
                    kind: ResetKind::Async,
                    signal: rst,
                    value: c,
                }),
            },
            None,
            None,
        )
        .unwrap();
    ok(&ir);
    // Operands: clk, d, rst, value.
    ir.args_value.set(slot(&ir, reg, 3), other.raw());
    bad(
        &ir,
        "WRD0109",
        reg,
        "the asynchronous reset value wval#3 of wop#5 is not the result of a word.const op",
    );
}

#[test]
fn sync_reset_value_may_be_any_value() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let d = input(&mut ir, m, "d", 8);
    ir.add_op(
        m,
        OpSpec::Reg {
            name: "r2[7:0]",
            clk,
            d,
            en: None,
            reset: Some(Reset {
                kind: ResetKind::Sync,
                signal: rst,
                value: d,
            }),
        },
        None,
        None,
    )
    .unwrap();
    ok(&ir);
}

#[test]
fn reset_flag_bits_not_valid_is_wrd0109() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let d = input(&mut ir, m, "d", 8);
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "r3[7:0]",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    ok(&ir);
    for (flags, text) in [
        (4, "an asynchronous reset without a reset"),
        (32, "set a bit above bit 4"),
        (1 << 31, "set a bit above bit 4"),
    ] {
        ir.ops_attr.set(reg.raw(), [flags, 0]);
        bad(&ir, "WRD0109", reg, text);
    }
    // A reset under the enable without an enable.
    ir.ops_attr.set(reg.raw(), [8, 0]);
    bad(&ir, "WRD0122", reg, "under the enable without an enable");
}

#[test]
fn constant_pool_is_checked() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let c = konst(&mut ir, m, 4, 5);
    ok(&ir);
    let op = ir.value_op(c);
    let [start, _] = ir.op_attr(op);
    ir.consts_words.set(start, 0xf5);
    bad(&ir, "WRD0109", op, "a bit set above its width of 4");
    ir.consts_words.set(start, 5);
    ir.ops_attr.set(op.raw(), [start, 7]);
    bad(
        &ir,
        "WRD0109",
        op,
        "constant words 0+7 of wop#0 are outside the pool",
    );
}

#[test]
fn comb_cycle_is_wrd0104() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let add = nary(&mut ir, m, OpKind::Add, &[a, b]);
    let av = val(&ir, add);
    let not = nary(&mut ir, m, OpKind::Not, &[av]);
    ok(&ir);
    ir.set_arg(add, 1, val(&ir, not)).unwrap();
    let r = run(&ir, &table(0));
    let d: Vec<_> = r
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "WRD0104")
        .collect();
    assert_eq!(d.len(), 1, "{:?}", codes(&r));
    let (x, y) = (add.raw(), not.raw());
    assert!(
        d[0].message.contains(&format!("wop#{x}, wop#{y}")),
        "{}",
        d[0].message
    );
    assert_eq!(d[0].severity(), Severity::Error);
    assert_eq!(d[0].payload["op"], x);
    assert_eq!(d[0].payload["module"], "top");
    assert_eq!(d[0].payload["ops"], serde_json::json!([x, y]));
    assert!(d[0].message.starts_with("combinational cycle in top: "));
}

#[test]
fn self_loop_is_wrd0104() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let n = nary(&mut ir, m, OpKind::Not, &[a]);
    ir.set_arg(n, 0, val(&ir, n)).unwrap();
    bad(
        &ir,
        "WRD0104",
        n,
        &format!("combinational cycle in top: {n}"),
    );
}

#[test]
fn reg_breaks_cycle() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let d = input(&mut ir, m, "d", 8);
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "r4[7:0]",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let rv = val(&ir, reg);
    let not = nary(&mut ir, m, OpKind::Not, &[rv]);
    ir.set_arg(reg, 1, val(&ir, not)).unwrap();
    ok(&ir);
}

#[test]
fn latch_cycle_allowed() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 8);
    let latch = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "l1[7:0]",
                en,
                d,
            },
            None,
            None,
        )
        .unwrap();
    let lv = val(&ir, latch);
    let not = nary(&mut ir, m, OpKind::Not, &[lv]);
    ir.set_arg(latch, 1, val(&ir, not)).unwrap();
    ok(&ir);
}

#[test]
fn clock_gate_enable_cuts_cycle() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let en = input(&mut ir, m, "en", 1);
    let te = konst(&mut ir, m, 1, 0);
    let cg = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                name: "c1",
                clk,
                en,
                te,
            },
            None,
            None,
        )
        .unwrap();
    let q = val(&ir, cg);
    ir.set_arg(cg, 1, q).unwrap();
    ir.set_arg(cg, 2, q).unwrap();
    ok(&ir);
    // The clock operand is a combinational path.
    ir.set_arg(cg, 0, q).unwrap();
    bad(
        &ir,
        "WRD0104",
        cg,
        &format!("combinational cycle in top: {cg}"),
    );
}

/// A callee `c` with inputs `a`, `b` and outputs `y0 = not a`, `y1 = not b`, or with a
/// register on `y0`.
fn callee(ir: &mut WordIr, registered: bool) -> WModuleId {
    let c = ir.add_module("c").unwrap();
    let clk = input(ir, c, "clk", 1);
    let a = input(ir, c, "a", 8);
    let b = input(ir, c, "b", 8);
    let na = nary(ir, c, OpKind::Not, &[a]);
    let nb = nary(ir, c, OpKind::Not, &[b]);
    let y0 = if registered {
        let r = ir
            .add_op(
                c,
                OpSpec::Reg {
                    name: "r5[7:0]",
                    clk,
                    d: val(ir, na),
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        val(ir, r)
    } else {
        val(ir, na)
    };
    output(ir, c, "y0", y0);
    output(ir, c, "y1", val(ir, nb));
    c
}

fn parent(ir: &mut WordIr, c: WModuleId) -> (OpId, ValueId, ValueId) {
    let m = ir.add_module("top").unwrap();
    let clk = input(ir, m, "clk", 1);
    let x = input(ir, m, "x", 8);
    let i = ir
        .add_op(
            m,
            OpSpec::Inst {
                callee: c,
                name: "i",
                args: &[clk, x, x],
            },
            None,
            None,
        )
        .unwrap();
    (i, ValueId::new(ir.op_results(i).start), x)
}

#[test]
fn inst_summary_cycle_is_wrd0104() {
    let mut ir = WordIr::new();
    let c = callee(&mut ir, false);
    let (i, y0, _) = parent(&mut ir, c);
    ok(&ir);
    // Feed y0 back into the input `a` (operand 1).
    let m = ir.op_module(i);
    let n = nary(&mut ir, m, OpKind::Not, &[y0]);
    ir.set_arg(i, 1, val(&ir, n)).unwrap();
    bad(
        &ir,
        "WRD0104",
        i,
        &format!("combinational cycle in top: {i}, {n}"),
    );
}

#[test]
fn inst_through_reg_ok() {
    let mut ir = WordIr::new();
    let c = callee(&mut ir, true);
    let (i, y0, _) = parent(&mut ir, c);
    let m = ir.op_module(i);
    let n = nary(&mut ir, m, OpKind::Not, &[y0]);
    ir.set_arg(i, 1, val(&ir, n)).unwrap();
    ok(&ir);
}

#[test]
fn inst_summary_is_per_port() {
    let mut ir = WordIr::new();
    let c = callee(&mut ir, false);
    let (i, _, _) = parent(&mut ir, c);
    let m = ir.op_module(i);
    // y1 depends on `b` only, so feeding y1 into `a` is no cycle.
    let y1 = ValueId::new(ir.op_results(i).start + 1);
    let n = nary(&mut ir, m, OpKind::Not, &[y1]);
    ir.set_arg(i, 1, val(&ir, n)).unwrap();
    ok(&ir);
    // Feeding y1 into `b` is one.
    ir.set_arg(i, 2, val(&ir, n)).unwrap();
    bad(
        &ir,
        "WRD0104",
        i,
        &format!("combinational cycle in top: {i}, {n}"),
    );
}

/// A library module `icg` (inputs `CLK`, `GATE`, output `GCLK`) and a parent that
/// instantiates it. Returns the instance, its result and the enable it is fed.
fn library_parent(ir: &mut WordIr) -> (OpId, ValueId, ValueId) {
    library_parent_with(ir, true)
}

/// Like `library_parent`; `combinational` says whether `GCLK` depends on the inputs.
fn library_parent_with(ir: &mut WordIr, combinational: bool) -> (OpId, ValueId, ValueId) {
    let c = ir.add_library_module("icg").unwrap();
    let clk = input(ir, c, "CLK", 1);
    let gate = input(ir, c, "GATE", 1);
    let deps = [clk, gate];
    ir.add_op(
        c,
        OpSpec::LibraryOutput {
            name: "GCLK",
            width: 1,
            deps: if combinational { &deps } else { &[] },
        },
        None,
        None,
    )
    .unwrap();
    let m = ir.add_module("top").unwrap();
    let clk = input(ir, m, "clk", 1);
    let en = input(ir, m, "en", 1);
    let i = ir
        .add_op(
            m,
            OpSpec::Inst {
                callee: c,
                name: "g",
                args: &[clk, en],
            },
            None,
            None,
        )
        .unwrap();
    (i, val(ir, i), en)
}

#[test]
fn library_instance_verifies() {
    let mut ir = WordIr::new();
    let (i, g, _) = library_parent(&mut ir);
    let m = ir.op_module(i);
    output(&mut ir, m, "gclk", g);
    ok(&ir);
}

#[test]
fn library_module_body_is_wrd0118() {
    let mut ir = WordIr::new();
    let (_, _, _) = library_parent(&mut ir);
    let cell = ir.modules()[0];
    // Flip an ordinary module into a library module: its body is now an error.
    let m = ir.add_module("body").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let n = nary(&mut ir, m, OpKind::Not, &[a]);
    ir.modules_library.set(m.raw(), true);
    let r = run(&ir, &table(0));
    expect(&r, "WRD0118", n, "library module body");
    assert_eq!(count(&r, "WRD0118"), 1, "{:?}", r.diags);
    assert!(ir.is_library(cell));
}

#[test]
fn library_output_shape_is_checked() {
    // A library output that has a driver, or an ordinary output that has none, is an
    // operand count error.
    let mut ir = WordIr::new();
    let (i, g, _) = library_parent(&mut ir);
    let m = ir.op_module(i);
    let out = output(&mut ir, m, "gclk", g);
    ir.ops_args.set(out.raw(), [0, 0]);
    bad(&ir, "WRD0102", out, "word.output takes exactly 1 operands");
}

#[test]
fn library_output_without_dependencies_has_no_paths() {
    // `GCLK` depends on no input (a sequential cell), so feeding it back is no cycle.
    let mut ir = WordIr::new();
    let (i, g, _) = library_parent_with(&mut ir, false);
    let m = ir.op_module(i);
    let n = nary(&mut ir, m, OpKind::Not, &[g]);
    ir.set_arg(i, 1, val(&ir, n)).unwrap();
    ok(&ir);
}

#[test]
fn library_output_form_is_wrd0119() {
    // An output that lists an input twice.
    let mut ir = WordIr::new();
    let (i, _, _) = library_parent(&mut ir);
    let cell = ir.modules()[0];
    let out = ir.ops_of(cell)[2];
    let first = slot(&ir, out, 0);
    let second = slot(&ir, out, 1);
    ir.args_value.set(second, *ir.args_value.get(first));
    let r = run(&ir, &table(0));
    expect(
        &r,
        "WRD0119",
        out,
        "depends on wval#0, which is not an input after the previous one",
    );
    let _ = i;
    // An output of an ordinary module that has a result, and a library output that has none.
    let mut ir = WordIr::new();
    let m = ir.add_module("m").unwrap();
    let a = input(&mut ir, m, "a", 1);
    let out = output(&mut ir, m, "y", a);
    ir.modules_library.set(m.raw(), true);
    let r = run(&ir, &table(0));
    expect(
        &r,
        "WRD0119",
        out,
        "an output of the library module m has 0 results, not 1",
    );
    let mut ir = WordIr::new();
    let (i, g, _) = library_parent(&mut ir);
    let top = ir.op_module(i);
    let out = output(&mut ir, top, "y", g);
    ir.ops_results.set(out.raw(), [ir.value_count(), 1]);
    let r = run(&ir, &table(0));
    assert!(
        r.diags
            .iter()
            .any(|d| d.code().as_str() == "WRD0119" && d.message.contains("ordinary module top")),
        "{:?}",
        r.diags
    );
}

#[test]
fn library_instance_in_loop_is_wrd0104() {
    // `GCLK` depends on both inputs, so a loop through the cell is a cycle.
    let mut ir = WordIr::new();
    let (i, g, _) = library_parent(&mut ir);
    let m = ir.op_module(i);
    let n = nary(&mut ir, m, OpKind::Not, &[g]);
    ir.set_arg(i, 1, val(&ir, n)).unwrap();
    bad(
        &ir,
        "WRD0104",
        i,
        &format!("combinational cycle in top: {i}, {n}"),
    );
    // A register on the way cuts the loop.
    let mut ir = WordIr::new();
    let (i, g, _) = library_parent(&mut ir);
    let m = ir.op_module(i);
    let clk = ValueId::new(ir.op_results(ir.ops_of(m)[0]).start);
    let r = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "r6",
                clk,
                d: g,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    ir.set_arg(i, 1, val(&ir, r)).unwrap();
    ok(&ir);
}

fn tagged(ir: &mut WordIr, m: WModuleId, r: u32) -> OpId {
    ir.add_op(
        m,
        OpSpec::Undef { width: 1 },
        Some(DpRegionId::new(r)),
        None,
    )
    .unwrap()
}

#[test]
fn dead_dp_region_is_wrd0107() {
    let mut db = Db::new();
    let mut t = db.begin();
    let r0 = t.add_dp_region("r0");
    t.add_dp_region("r1");
    let _ = t.commit("regions");
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let op = tagged(&mut ir, m, 0);
    let t0 = db.snapshot().design.dp_regions.clone();
    assert_eq!(run(&ir, &t0).diags.len(), 0);
    let mut t = db.begin();
    t.dissolve_dp_region(r0).unwrap();
    let _ = t.commit("dissolve");
    let t1 = db.snapshot().design.dp_regions.clone();
    let r = run(&ir, &t1);
    expect(&r, "WRD0107", op, "dp_region#0 of wop#0 is dissolved");
    assert_eq!(count(&r, "WRD0107"), 1);
}

#[test]
fn dp_region_out_of_range_is_wrd0107() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let op = tagged(&mut ir, m, 3);
    let t = table(2);
    let text = "dp_region#3 of wop#0 is outside the region table of 2 rows";
    expect(&run(&ir, &t), "WRD0107", op, text);
    expect(&run(&ir.golden(), &t), "WRD0107", op, text);
    // A killed op is still checked for range.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let op = tagged(&mut ir, m, 3);
    ir.kill_op(op).unwrap();
    expect(&run(&ir, &t), "WRD0107", op, text);
}

#[test]
fn killed_op_with_dead_region_is_ok() {
    let mut db = Db::new();
    let mut t = db.begin();
    let r0 = t.add_dp_region("r0");
    let _ = t.commit("regions");
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let op = tagged(&mut ir, m, 0);
    ir.kill_op(op).unwrap();
    let mut t = db.begin();
    t.dissolve_dp_region(r0).unwrap();
    let _ = t.commit("dissolve");
    let r = run(&ir, &db.snapshot().design.dp_regions);
    assert_eq!(codes(&r), Vec::<String>::new());
}

#[test]
fn dp_region_across_modules_is_wrd0107() {
    let mut ir = WordIr::new();
    let m = ir.add_module("a").unwrap();
    let n = ir.add_module("b").unwrap();
    tagged(&mut ir, m, 0);
    let second = tagged(&mut ir, n, 0);
    let t = table(1);
    expect(
        &run(&ir, &t),
        "WRD0107",
        second,
        "dp_region#0 has ops in wmod#0 and in wmod#1",
    );
    // A golden value is checked for range only.
    assert_eq!(codes(&run(&ir.golden(), &t)), Vec::<String>::new());
}

#[test]
fn results_out_of_order_is_wrd0108() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    ok(&ir);
    let (oa, ob) = (ir.value_op(a), ir.value_op(b));
    ir.ops_results.set(oa.raw(), [1, 1]);
    ir.ops_results.set(ob.raw(), [0, 1]);
    ir.values_op.set(0, ob.raw());
    ir.values_op.set(1, oa.raw());
    bad(
        &ir,
        "WRD0108",
        oa,
        "results of wop#0 start at wval#1, the next free value is wval#0",
    );
}

#[test]
fn port_index_gap_is_wrd0108() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    output(&mut ir, m, "y", a);
    ok(&ir);
    let ob = ir.value_op(b);
    let [name, _] = ir.op_attr(ob);
    ir.ops_attr.set(ob.raw(), [name, 5]);
    bad(
        &ir,
        "WRD0108",
        ob,
        "wop#1 has port index 5, its place in the order of its direction is 1",
    );
    ir.ops_attr.set(ob.raw(), [name, 1]);
    ok(&ir);
    // Indices are per direction: the output is output 0, not port 2.
    let y = OpId::new(ir.op_count() - 1);
    let [yn, yi] = ir.op_attr(y);
    assert_eq!(yi, 0);
    ir.ops_attr.set(y.raw(), [yn, 2]);
    bad(
        &ir,
        "WRD0108",
        y,
        "wop#2 has port index 2, its place in the order of its direction is 0",
    );
}

#[test]
fn killed_port_is_wrd0120() {
    let mut ir = WordIr::new();
    let callee = ir.add_module("callee").unwrap();
    let a = input(&mut ir, callee, "a", 8);
    let b = input(&mut ir, callee, "b", 8);
    output(&mut ir, callee, "y", b);
    let top = ir.add_module("top").unwrap();
    let x = input(&mut ir, top, "x", 8);
    let w = input(&mut ir, top, "w", 8);
    ir.add_op(
        top,
        OpSpec::Inst {
            callee,
            name: "u",
            args: &[x, w],
        },
        None,
        None,
    )
    .unwrap();
    ok(&ir);
    // The builder refuses to kill a port, so a loaded value is the only way in.
    let oa = ir.value_op(a);
    ir.ops_alive.set(oa.raw(), false);
    bad(&ir, "WRD0120", oa, "port");
}

#[test]
fn onehot_const_select_proved() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let c = input(&mut ir, m, "c", 8);
    let sel = konst(&mut ir, m, 3, 0b100);
    ir.add_op(
        m,
        OpSpec::OnehotMux {
            sel,
            data: &[a, b, c],
        },
        None,
        None,
    )
    .unwrap();
    let r = ok(&ir);
    assert_eq!(r.assumed.len(), 0);
}

fn onehot_with_select(sel_width: u32, sel_value: Option<u64>) -> (WordIr, OpId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let sel = match sel_value {
        Some(v) => konst(&mut ir, m, sel_width, v),
        None => input(&mut ir, m, "s", sel_width),
    };
    let op = ir
        .add_op(m, OpSpec::OnehotMux { sel, data: &[a, b] }, None, None)
        .unwrap();
    (ir, op)
}

#[test]
fn onehot_unknown_select_noted() {
    let (ir, op) = onehot_with_select(2, None);
    let r = run(&ir, &table(0));
    assert_eq!(codes(&r), ["WRD0110"]);
    assert_eq!(r.diags[0].severity(), Severity::Note);
    assert_eq!(r.assumed, [op]);
    assert_eq!(r.diags[0].payload["op"], op.raw());
    assert!(r.is_ok());
}

#[test]
fn onehot_const_two_hot_warns() {
    let (ir, op) = onehot_with_select(2, Some(0b11));
    let r = run(&ir, &table(0));
    assert_eq!(codes(&r), ["WRD0111"]);
    assert_eq!(r.diags[0].severity(), Severity::Warning);
    assert_eq!(r.assumed.len(), 0);
    assert!(r.is_ok());
    expect(&r, "WRD0111", op, "is never one-hot");
}

#[test]
fn onehot_const_zero_warns() {
    let (ir, op) = onehot_with_select(2, Some(0));
    let r = run(&ir, &table(0));
    assert_eq!(codes(&r), ["WRD0111"]);
    expect(&r, "WRD0111", op, "is never one-hot");
}

/// The value of an `nary` op.
fn nv(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = nary(ir, m, kind, args);
    val(ir, op)
}

/// A module with a 2-bit input `x` and the one-bit tests `x == k` for each `k` of `ks`, as the
/// parts of the select of a `onehot_mux` of 8-bit inputs; `extra` adds the bits after them.
fn decoded(
    ks: &[u64],
    extra: impl FnOnce(&mut WordIr, WModuleId, &[ValueId]) -> Vec<ValueId>,
) -> Report {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = input(&mut ir, m, "x", 2);
    let mut hits = Vec::new();
    for k in ks {
        let c = konst(&mut ir, m, 2, *k);
        let op = ir
            .add_op(
                m,
                OpSpec::Icmp {
                    pred: Pred::Eq,
                    a: x,
                    b: c,
                },
                None,
                None,
            )
            .unwrap();
        hits.push(val(&ir, op));
    }
    hits.extend(extra(&mut ir, m, &hits));
    let data: Vec<ValueId> = (0..hits.len())
        .map(|i| input(&mut ir, m, &format!("d{i}"), 8))
        .collect();
    hits.reverse();
    let sel = nv(&mut ir, m, OpKind::Concat, &hits);
    ir.add_op(m, OpSpec::OnehotMux { sel, data: &data }, None, None)
        .unwrap();
    run(&ir, &table(0))
}

#[test]
fn onehot_decode_of_every_value_is_proved() {
    let r = decoded(&[0, 1, 2, 3], |_, _, _| Vec::new());
    assert_eq!(codes(&r), Vec::<String>::new());
    assert_eq!(r.assumed.len(), 0);
}

#[test]
fn onehot_decode_that_misses_a_value_is_assumed() {
    let r = decoded(&[0, 1, 2], |_, _, _| Vec::new());
    assert_eq!(codes(&r), ["WRD0110"]);
}

#[test]
fn onehot_decode_with_its_else_is_proved() {
    // x == 0, x == 2 and the else: not (x == 0 or x == 2).
    let r = decoded(&[0, 2], |ir, m, hits| {
        let any = nv(ir, m, OpKind::Or, hits);
        vec![nv(ir, m, OpKind::Not, &[any])]
    });
    assert_eq!(codes(&r), Vec::<String>::new());
    // The else of another set of values is not the complement of the tests.
    let r = decoded(&[0, 2], |ir, m, hits| {
        vec![nv(ir, m, OpKind::Not, &hits[..1])]
    });
    assert_eq!(codes(&r), ["WRD0110"]);
}

#[test]
fn onehot_decode_with_a_label_twice_is_assumed() {
    // x == 1 in two bits: both are set together.
    let r = decoded(&[0, 1, 1, 2, 3], |_, _, _| Vec::new());
    assert_eq!(codes(&r), ["WRD0110"]);
}

#[test]
fn onehot_decode_looks_through_extensions() {
    // x is 2 bits; the tests are made on its 3-bit extensions, zero or sign, as a `case` of a
    // wider label does: x == 0, x == 1 (sext), x == 2 (zext), x == 3 (sext: 3'b111).
    let build = |last: u64| {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let x = input(&mut ir, m, "x", 2);
        let z = ir
            .add_op(
                m,
                OpSpec::Ext {
                    kind: OpKind::Zext,
                    a: x,
                    width: 3,
                },
                None,
                None,
            )
            .unwrap();
        let sx = ir
            .add_op(
                m,
                OpSpec::Ext {
                    kind: OpKind::Sext,
                    a: x,
                    width: 3,
                },
                None,
                None,
            )
            .unwrap();
        let (z, sx) = (val(&ir, z), val(&ir, sx));
        let mut hits = Vec::new();
        for (e, k) in [(z, 0), (sx, 1), (z, 2), (sx, last)] {
            let c = konst(&mut ir, m, 3, k);
            let op = ir
                .add_op(
                    m,
                    OpSpec::Icmp {
                        pred: Pred::Eq,
                        a: e,
                        b: c,
                    },
                    None,
                    None,
                )
                .unwrap();
            hits.push(val(&ir, op));
        }
        let data: Vec<ValueId> = (0..4)
            .map(|i| input(&mut ir, m, &format!("d{i}"), 8))
            .collect();
        hits.reverse();
        let sel = nv(&mut ir, m, OpKind::Concat, &hits);
        ir.add_op(m, OpSpec::OnehotMux { sel, data: &data }, None, None)
            .unwrap();
        run(&ir, &table(0))
    };
    assert_eq!(codes(&build(0b111)), Vec::<String>::new());
    // 3'b011 is no sign extension of a 2-bit value, so that test is never true and x == 3 is
    // not covered.
    assert_eq!(codes(&build(0b011)), ["WRD0110"]);
}

/// A `onehot_mux` over a 4-bit input `x` whose select bits are the items of a `casez`: each item
/// is the `or` of its patterns `(mask, value)`, and `else_` adds the `not` of all of them. A
/// pattern of the whole value is `x == value`, one of the upper bits only is
/// `extract(x, low) == value >> low` (the form after `narrow`), any other is
/// `and(x, mask) == value` (the form of the frontend).
fn patterned(items: &[&[(u64, u64)]], else_: bool) -> Report {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = input(&mut ir, m, "x", 4);
    let mut hits = Vec::new();
    for item in items {
        let mut tests = Vec::new();
        for (mask, v) in *item {
            let (e, k, w) = if *mask == 0xf {
                (x, *v, 4)
            } else if [0x8, 0xc, 0xe].contains(mask) {
                let low = mask.trailing_zeros();
                let op = ir
                    .add_op(
                        m,
                        OpSpec::Extract {
                            a: x,
                            low,
                            width: 4 - low,
                        },
                        None,
                        None,
                    )
                    .unwrap();
                (val(&ir, op), v >> low, 4 - low)
            } else {
                let c = konst(&mut ir, m, 4, *mask);
                (nv(&mut ir, m, OpKind::And, &[x, c]), *v, 4)
            };
            let c = konst(&mut ir, m, w, k);
            let op = ir
                .add_op(
                    m,
                    OpSpec::Icmp {
                        pred: Pred::Eq,
                        a: e,
                        b: c,
                    },
                    None,
                    None,
                )
                .unwrap();
            tests.push(val(&ir, op));
        }
        hits.push(if tests.len() == 1 {
            tests[0]
        } else {
            nv(&mut ir, m, OpKind::Or, &tests)
        });
    }
    if else_ {
        let any = nv(&mut ir, m, OpKind::Or, &hits);
        hits.push(nv(&mut ir, m, OpKind::Not, &[any]));
    }
    let data: Vec<ValueId> = (0..hits.len())
        .map(|i| input(&mut ir, m, &format!("d{i}"), 8))
        .collect();
    hits.reverse();
    let sel = nv(&mut ir, m, OpKind::Concat, &hits);
    ir.add_op(m, OpSpec::OnehotMux { sel, data: &data }, None, None)
        .unwrap();
    run(&ir, &table(0))
}

#[test]
fn onehot_decode_of_disjoint_wildcard_items_is_proved() {
    // casez (x) 4'b01??, 4'b0000, 4'b0010 or 4'b0011, default: the patterns are disjoint, and
    // the else makes them total.
    let items: [&[(u64, u64)]; 3] = [&[(0xc, 0x4)], &[(0xf, 0x0)], &[(0xf, 0x2), (0xf, 0x3)]];
    assert_eq!(codes(&patterned(&items, true)), Vec::<String>::new());
    // The same with the wildcard item as a mask of the low bits: 4'b?1?0.
    let items: [&[(u64, u64)]; 2] = [&[(0x5, 0x4)], &[(0xf, 0x0), (0xf, 0x1)]];
    assert_eq!(codes(&patterned(&items, true)), Vec::<String>::new());
}

#[test]
fn onehot_decode_of_overlapping_wildcard_items_is_assumed() {
    // 4'b01?? holds 4'b0101: both bits are set for x = 5.
    let items: [&[(u64, u64)]; 2] = [&[(0xc, 0x4)], &[(0xf, 0x5)]];
    assert_eq!(codes(&patterned(&items, true)), ["WRD0110"]);
    // 4'b?1?0 and 4'b01?? meet at 4'b0100.
    let items: [&[(u64, u64)]; 2] = [&[(0x5, 0x4)], &[(0xc, 0x4)]];
    assert_eq!(codes(&patterned(&items, true)), ["WRD0110"]);
}

#[test]
fn onehot_decode_of_wildcard_items_that_cover_every_value_is_total() {
    // 4'b0???, 4'b10??, 4'b110?, 4'b1110, 4'b1111: every value, no else.
    let items: [&[(u64, u64)]; 4] = [
        &[(0x8, 0x0)],
        &[(0xc, 0x8)],
        &[(0xe, 0xc)],
        &[(0xf, 0xe), (0xf, 0xf)],
    ];
    assert_eq!(codes(&patterned(&items, false)), Vec::<String>::new());
    // Without 4'b1110 the value 14 sets no bit.
    let items: [&[(u64, u64)]; 4] = [&[(0x8, 0x0)], &[(0xc, 0x8)], &[(0xe, 0xc)], &[(0xf, 0xf)]];
    assert_eq!(codes(&patterned(&items, false)), ["WRD0110"]);
    // Masks of the low bits: 4'b???0 and 4'b???1 cover every value.
    let items: [&[(u64, u64)]; 2] = [&[(0x1, 0x0)], &[(0x1, 0x1)]];
    assert_eq!(codes(&patterned(&items, false)), Vec::<String>::new());
}

#[test]
fn onehot_decode_of_a_mask_that_drops_a_one_of_the_value_never_holds() {
    // and(x, 4'b0100) == 4'b0101 is never true, so it covers nothing: with 4'b1???, 4'b00??
    // and it, the values 4'b01?? set no bit.
    let items: [&[(u64, u64)]; 3] = [&[(0x8, 0x8)], &[(0xc, 0x0)], &[(0x4, 0x5)]];
    assert_eq!(codes(&patterned(&items, false)), ["WRD0110"]);
}

/// A `onehot_mux` whose select bits are the tests `and(sext(y), mask) == value` over a 2-bit
/// input `y` sign-extended to 4 bits (a full mask is `sext(y) == value`), no else.
fn sext_patterned(items: &[(u64, u64)]) -> Report {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let y = input(&mut ir, m, "y", 2);
    let sx = ir
        .add_op(
            m,
            OpSpec::Ext {
                kind: OpKind::Sext,
                a: y,
                width: 4,
            },
            None,
            None,
        )
        .unwrap();
    let sx = val(&ir, sx);
    let mut hits = Vec::new();
    for (mask, v) in items {
        let e = if *mask == 0xf {
            sx
        } else {
            let c = konst(&mut ir, m, 4, *mask);
            nv(&mut ir, m, OpKind::And, &[sx, c])
        };
        let c = konst(&mut ir, m, 4, *v);
        let op = ir
            .add_op(
                m,
                OpSpec::Icmp {
                    pred: Pred::Eq,
                    a: e,
                    b: c,
                },
                None,
                None,
            )
            .unwrap();
        hits.push(val(&ir, op));
    }
    let data: Vec<ValueId> = (0..hits.len())
        .map(|i| input(&mut ir, m, &format!("d{i}"), 8))
        .collect();
    hits.reverse();
    let sel = nv(&mut ir, m, OpKind::Concat, &hits);
    ir.add_op(m, OpSpec::OnehotMux { sel, data: &data }, None, None)
        .unwrap();
    run(&ir, &table(0))
}

#[test]
fn onehot_decode_reads_a_masked_sign_extension_as_its_top_bit() {
    // and(sext(y), 4'b1100) == 4'b1100 cares for the copies of y[1] only: y[1] = 1, y = 2 or 3.
    // With y == 0 and y == 1 every value is held once.
    assert_eq!(
        codes(&sext_patterned(&[(0xc, 0xc), (0xf, 0x0), (0xf, 0x1)])),
        Vec::<String>::new()
    );
    // and(sext(y), 4'b1010) == 4'b1000 wants y[1] = 1 (bit 3) and y[1] = 0 (bit 1): never true,
    // so y = 2 and y = 3 set no bit.
    assert_eq!(
        codes(&sext_patterned(&[(0xa, 0x8), (0xf, 0x0), (0xf, 0x1)])),
        ["WRD0110"]
    );
    // and(sext(y), 4'b0001) == 4'b0001 cares for no copy of the top bit: y[0] = 1, which
    // meets y == 1.
    assert_eq!(
        codes(&sext_patterned(&[(0x1, 0x1), (0xf, 0x1)])),
        ["WRD0110"]
    );
}

#[test]
fn onehot_decode_of_two_results_of_one_instance_is_assumed() {
    // `q == 1` and `p == 0` over two 1-bit results of one `inst` test two values, not one: both
    // are set when q = 1 and p = 0. The key is the value, never the op that makes it.
    let mut ir = WordIr::new();
    let callee = ir.add_module("callee").unwrap();
    let a = input(&mut ir, callee, "a", 1);
    let b = input(&mut ir, callee, "b", 1);
    output(&mut ir, callee, "p", a);
    output(&mut ir, callee, "q", b);
    let m = ir.add_module("top").unwrap();
    let (x, y) = (input(&mut ir, m, "x", 1), input(&mut ir, m, "y", 1));
    let inst = ir
        .add_op(
            m,
            OpSpec::Inst {
                callee,
                name: "u",
                args: &[x, y],
            },
            None,
            None,
        )
        .unwrap();
    let results = ir.op_results(inst);
    let (p, q) = (ValueId::new(results.start), ValueId::new(results.start + 1));
    let (zero, one) = (konst(&mut ir, m, 1, 0), konst(&mut ir, m, 1, 1));
    let hq = ir
        .add_op(
            m,
            OpSpec::Icmp {
                pred: Pred::Eq,
                a: q,
                b: one,
            },
            None,
            None,
        )
        .unwrap();
    let hp = ir
        .add_op(
            m,
            OpSpec::Icmp {
                pred: Pred::Eq,
                a: p,
                b: zero,
            },
            None,
            None,
        )
        .unwrap();
    let (hq, hp) = (val(&ir, hq), val(&ir, hp));
    let sel = nv(&mut ir, m, OpKind::Concat, &[hq, hp]);
    let (d0, d1) = (input(&mut ir, m, "d0", 8), input(&mut ir, m, "d1", 8));
    ir.add_op(
        m,
        OpSpec::OnehotMux {
            sel,
            data: &[d0, d1],
        },
        None,
        None,
    )
    .unwrap();
    assert_eq!(codes(&run(&ir, &table(0))), ["WRD0110"]);
}

#[test]
fn onehot_decode_of_two_values_is_assumed() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = input(&mut ir, m, "x", 1);
    let y = input(&mut ir, m, "y", 1);
    let one = konst(&mut ir, m, 1, 1);
    let zero = konst(&mut ir, m, 1, 0);
    let hx = ir
        .add_op(
            m,
            OpSpec::Icmp {
                pred: Pred::Eq,
                a: x,
                b: one,
            },
            None,
            None,
        )
        .unwrap();
    let hy = ir
        .add_op(
            m,
            OpSpec::Icmp {
                pred: Pred::Eq,
                a: y,
                b: zero,
            },
            None,
            None,
        )
        .unwrap();
    let (vy, vx) = (val(&ir, hy), val(&ir, hx));
    let sel = nv(&mut ir, m, OpKind::Concat, &[vy, vx]);
    let (a, b) = (input(&mut ir, m, "a", 8), input(&mut ir, m, "b", 8));
    ir.add_op(m, OpSpec::OnehotMux { sel, data: &[a, b] }, None, None)
        .unwrap();
    assert_eq!(codes(&run(&ir, &table(0))), ["WRD0110"]);
}

#[test]
fn onehot_budget_is_passed_to_the_prover() {
    struct Spy(std::cell::Cell<u64>);
    impl OneHotProver for Spy {
        fn prove(&self, _: &WordIr, _: OpId, conflicts: u64) -> OneHot {
            self.0.set(conflicts);
            OneHot::Proved
        }
    }
    let (ir, _) = onehot_with_select(2, None);
    let spy = Spy(std::cell::Cell::new(0));
    let r = verify(
        &ir,
        &table(0),
        &VerifyOptions {
            onehot_conflicts: 77,
            prover: &spy,
        },
    );
    assert_eq!(r.diags.len(), 0);
    assert_eq!(spy.0.get(), 77);
    assert_eq!(
        StructuralProver.prove(&ir, OpId::new(0), 0),
        OneHot::Unknown
    );
}

#[test]
fn golden_verifies_after_dissolve() {
    let mut db = Db::new();
    let mut t = db.begin();
    let r0 = t.add_dp_region("r0");
    t.add_dp_region("r1");
    let _ = t.commit("regions");
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = tagged(&mut ir, m, 0);
    let golden = ir.golden();
    let mut t = db.begin();
    t.set_extension(Arc::new(ir)).unwrap();
    t.set_extension(Arc::new(golden)).unwrap();
    let _ = t.commit("word");
    let mut t = db.begin();
    t.dissolve_dp_region(r0).unwrap();
    let _ = t.commit("dissolve");
    let snap = db.snapshot();
    let work = snap.design.ext::<WordIr>(&WORD).unwrap();
    let gold = snap.design.ext::<WordIr>(&WORD_GOLDEN).unwrap();
    assert_eq!(work.op_dp_region(a), None);
    assert_eq!(gold.op_dp_region(a), Some(r0));
    for ir in [work, gold] {
        let r = run(ir, &snap.design.dp_regions);
        assert!(r.is_ok(), "{:?}", r.diags);
    }
}

#[test]
fn diagnostics_are_sorted() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let c = input(&mut ir, m, "c", 4);
    let add = nary(&mut ir, m, OpKind::Add, &[a, b]);
    ir.args_value.set(slot(&ir, add, 1), c.raw());
    input(&mut ir, m, "a", 1);
    let r = run(&ir, &table(0));
    let got = codes(&r);
    assert!(got.contains(&"WRD0101".to_owned()));
    assert!(got.contains(&"WRD0105".to_owned()));
    assert!(got.contains(&"WRD0112".to_owned()));
    assert!(got.is_sorted(), "{got:?}");
    let again = run(&ir, &table(0));
    assert_eq!(r.diags, again.diags);
}

#[test]
fn payload_names_module_and_op_and_span() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let b = input(&mut ir, m, "b", 8);
    let add = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, b],
            },
            None,
            Some(crate::SrcSpan {
                file: "t.v",
                start: 3,
                end: 9,
            }),
        )
        .unwrap();
    ir.args_value.set(slot(&ir, add, 1), 99);
    let r = run(&ir, &table(0));
    let d = &r.diags[0];
    assert_eq!(d.payload["module"], "top");
    assert_eq!(d.payload["op"], add.raw());
    assert_eq!(
        d.locations,
        [craft_api::diag::Location::Span {
            file: "t.v".into(),
            start: 3,
            end: 9
        }]
    );
}

#[test]
fn knob_default_matches_spec() {
    let defs = WordKnobs::defs();
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].name, "word.onehot_conflicts");
    assert_eq!(defs[0].default, KnobValue::Int(1000));
    assert_eq!(defs[0].class, KnobClass::Semantic);
    assert_eq!(WordKnobs::default().onehot_conflicts, 1000);
}

// ----- builder output always verifies -----

pub(crate) type Step = (u8, usize, usize, usize, u32);

fn pick(ir: &WordIr, pool: &[ValueId], start: usize, width: u32) -> Option<ValueId> {
    (0..pool.len())
        .map(|k| pool[(start + k) % pool.len()])
        .find(|v| ir.value_width(*v) == width)
}

fn pick_any(pool: &[ValueId], i: usize) -> ValueId {
    pool[i % pool.len()]
}

#[allow(clippy::too_many_lines, reason = "one arm per op form")]
pub(crate) fn build(modules: &[Vec<Step>]) -> WordIr {
    let mut ir = WordIr::new();
    let mut made: Vec<WModuleId> = Vec::new();
    for (mi, steps) in modules.iter().enumerate() {
        let m = ir.add_module(&format!("m{mi}")).unwrap();
        let region = u32::try_from(mi)
            .ok()
            .filter(|r| *r < 3)
            .map(DpRegionId::new);
        let mut pool: Vec<ValueId> = Vec::new();
        for (k, w) in [1u32, 1, 4, 8].into_iter().enumerate() {
            pool.push(input(&mut ir, m, &format!("i{k}"), w));
        }
        let mut killable: Vec<OpId> = Vec::new();
        for &(kind, i, j, k, x) in steps {
            let tag = if x & 1 == 0 { region } else { None };
            let a = pick_any(&pool, i);
            let wa = ir.value_width(a);
            let b = pick(&ir, &pool, j, wa).unwrap();
            let one = pick(&ir, &pool, k, 1).unwrap();
            let id = ir.op_count();
            let nm = if wa == 1 {
                format!("s{id}")
            } else {
                format!("s{id}[{}:0]", wa - 1)
            };
            let nm_one = format!("s{id}");
            let spec = match kind % 18 {
                0 => OpSpec::Nary {
                    kind: OpKind::Add,
                    args: &[a, b, a],
                },
                1 => OpSpec::Nary {
                    kind: [OpKind::Not, OpKind::Neg, OpKind::AndR, OpKind::XorR]
                        [(x >> 4) as usize % 4],
                    args: &[a],
                },
                2 => OpSpec::Nary {
                    kind: [OpKind::Mul, OpKind::Sub, OpKind::DivU, OpKind::ShrS]
                        [(x >> 4) as usize % 4],
                    args: &[a, b],
                },
                3 => OpSpec::Extract {
                    a,
                    low: x % wa,
                    width: 1 + (x >> 8) % (wa - x % wa),
                },
                4 => OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &[a, b],
                },
                5 => OpSpec::Ext {
                    kind: OpKind::Zext,
                    a,
                    width: wa + 1 + (x >> 4) % 8,
                },
                6 => OpSpec::Icmp {
                    pred: Pred::from_code((x >> 4) % 10).unwrap(),
                    a,
                    b,
                },
                7 => OpSpec::Mux {
                    sel: one,
                    t: a,
                    f: b,
                },
                8 => {
                    let two = pick(&ir, &pool, k + 1, 1).unwrap();
                    let sel = ir
                        .add_op(
                            m,
                            OpSpec::Nary {
                                kind: OpKind::Concat,
                                args: &[one, two],
                            },
                            None,
                            None,
                        )
                        .unwrap();
                    pool.push(val(&ir, sel));
                    OpSpec::OnehotMux {
                        sel: val(&ir, sel),
                        data: &[a, b],
                    }
                }
                9 => {
                    let w = 1 + x % 70;
                    let bits = Bits::from_u64(w, u64::from(x) & ((1u64 << w.min(63)) - 1)).unwrap();
                    let op = ir.add_op(m, OpSpec::Const(&bits), tag, None).unwrap();
                    pool.push(val(&ir, op));
                    killable.push(op);
                    continue;
                }
                10 => {
                    let cw = pick(&ir, &pool, 0, wa).unwrap();
                    let c = if x & 2 == 0 {
                        let bits = Bits::from_u64(wa, 0).unwrap();
                        let op = ir.add_op(m, OpSpec::Const(&bits), tag, None).unwrap();
                        val(&ir, op)
                    } else {
                        cw
                    };
                    OpSpec::Reg {
                        name: &nm,
                        clk: pick_any(&pool, 0),
                        d: a,
                        en: (x & 4 != 0).then_some(one),
                        reset: (x & 8 != 0).then_some(Reset {
                            kind: if x & 16 != 0 && x & 2 == 0 {
                                ResetKind::Async
                            } else {
                                ResetKind::Sync
                            },
                            signal: one,
                            value: c,
                        }),
                    }
                }
                11 => OpSpec::Latch {
                    name: &nm,
                    en: one,
                    d: a,
                },
                12 => OpSpec::ClockGate {
                    name: &nm_one,
                    clk: one,
                    en: one,
                    te: pick_any(&pool, 1),
                },
                13 => {
                    if made.is_empty() {
                        continue;
                    }
                    let callee = made[i % made.len()];
                    let args: Vec<ValueId> = [1u32, 1, 4, 8]
                        .into_iter()
                        .enumerate()
                        .map(|(n, w)| pick(&ir, &pool, n + k, w).unwrap())
                        .collect();
                    let op = ir
                        .add_op(
                            m,
                            OpSpec::Inst {
                                callee,
                                name: &format!("u{}", ir.op_count()),
                                args: &args,
                            },
                            tag,
                            None,
                        )
                        .unwrap();
                    for r in ir.op_results(op) {
                        pool.push(ValueId::new(r));
                    }
                    killable.push(op);
                    continue;
                }
                14 => OpSpec::Replicate {
                    a,
                    count: 1 + x % 3,
                },
                15 => OpSpec::Tristate { en: one, data: a },
                16 => OpSpec::Undef { width: 1 + x % 40 },
                _ => {
                    if let Some(op) = killable.pop()
                        && ir.kill_op(op).is_ok()
                    {
                        let dead = ir.op_results(op);
                        pool.retain(|v| !dead.contains(&v.raw()));
                    }
                    continue;
                }
            };
            if let Ok(op) = ir.add_op(m, spec, tag, None) {
                for r in ir.op_results(op) {
                    pool.push(ValueId::new(r));
                }
                killable.push(op);
            }
        }
        for (n, v) in pool.iter().rev().take(3).enumerate() {
            output(&mut ir, m, &format!("o{n}"), *v);
        }
        made.push(m);
    }
    ir
}

pub(crate) fn step() -> impl Strategy<Value = Step> {
    (0u8..40, 0usize..64, 0usize..64, 0usize..64, any::<u32>())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn verify_accepts_builder_output(
        modules in proptest::collection::vec(proptest::collection::vec(step(), 0..40), 1..4)
    ) {
        let ir = build(&modules);
        let regions = table(3);
        let r = run(&ir, &regions);
        prop_assert!(r.is_ok(), "{:?}", r.diags);
        prop_assert!(codes(&r).iter().all(|c| c == "WRD0110"), "{:?}", codes(&r));
        let g = run(&ir.golden(), &regions);
        prop_assert!(g.is_ok());
    }
}

#[test]
fn wrong_result_count_is_wrd0116() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let n = nary(&mut ir, m, OpKind::Not, &[a]);
    ok(&ir);
    let [first, _] = *ir.ops_results.get(n.raw());
    ir.ops_results.set(n.raw(), [first, 2]);
    bad(&ir, "WRD0116", n, "word.not has 2 results, not 1");
    let r = run(&ir, &table(0));
    assert_eq!(count(&r, "WRD0101"), 0, "{:?}", codes(&r));
}

#[test]
fn string_out_of_range_is_wrd0117() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let op = ir.value_op(a);
    let [_, index] = ir.op_attr(op);
    ir.ops_attr.set(op.raw(), [999, index]);
    bad(&ir, "WRD0117", op, "the port name of wop#0 is wstr#999");
    let r = run(&ir, &table(0));
    assert_eq!(count(&r, "WRD0117"), 1, "{:?}", codes(&r));
    assert_eq!(count(&r, "WRD0105"), 0);
}

#[test]
fn module_name_out_of_range_is_wrd0117() {
    let mut ir = WordIr::new();
    let a = ir.add_module("a").unwrap();
    let b = ir.add_module("b").unwrap();
    ir.modules_name.set(a.raw(), 999);
    ir.modules_name.set(b.raw(), 999);
    let r = run(&ir, &table(0));
    assert_eq!(count(&r, "WRD0117"), 2, "{:?}", codes(&r));
    assert_eq!(count(&r, "WRD0112"), 0);
    let d = &r.diags[0];
    assert_eq!(d.payload["module"], a.raw());
    assert!(d.message.contains("wmod#0 is wstr#999"), "{}", d.message);
}

#[test]
fn result_range_overflow_does_not_panic() {
    let mut ir = WordIr::new();
    let c = callee(&mut ir, false);
    let (i, _, _) = parent(&mut ir, c);
    ir.ops_results.set(i.raw(), [u32::MAX, 2]);
    let r = run(&ir, &table(0));
    expect(&r, "WRD0113", i, "results 4294967295+2 outside");
}

#[test]
fn value_level_diagnostics_name_the_op() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let op = ir.value_op(a);
    ir.ops_results.set(op.raw(), [a.raw(), 0]);
    let r = run(&ir, &table(0));
    let d = r
        .diags
        .iter()
        .find(|d| d.code().as_str() == "WRD0113" && d.message.starts_with("wval#"))
        .unwrap();
    assert_eq!(d.payload["op"], op.raw());
    assert_eq!(d.payload["module"], "top");
}

/// A module with a register `q`, a latch `l` and a clock gate `g`, and its inputs.
fn named_seqs() -> (WordIr, WModuleId, [OpId; 3]) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let en = input(&mut ir, m, "en", 1);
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
    let latch = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "l[7:0]",
                en,
                d,
            },
            None,
            None,
        )
        .unwrap();
    let gate = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                name: "g",
                clk,
                en,
                te: en,
            },
            None,
            None,
        )
        .unwrap();
    (ir, m, [reg, latch, gate])
}

#[test]
fn sequential_names_are_wrd0121() {
    let (ir, _, [reg, latch, gate]) = named_seqs();
    ok(&ir);
    assert_eq!(ir.str(crate::StrId::new(ir.op_attr(reg)[1])), "q[7:0]");
    assert_eq!(ir.str(crate::StrId::new(ir.op_attr(latch)[1])), "l[7:0]");
    assert_eq!(ir.str(crate::StrId::new(ir.op_attr(gate)[1])), "g");

    // A repeated name: a latch called like the register.
    let (mut ir, m, [reg, ..]) = named_seqs();
    let en = ValueId::new(ir.op_results(OpId::new(1)).start);
    let d = ValueId::new(ir.op_results(OpId::new(2)).start);
    let twin = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "q[7:0]",
                en,
                d,
            },
            None,
            None,
        )
        .unwrap();
    bad(
        &ir,
        "WRD0121",
        twin,
        &format!("the name \"q[7:0]\" of {twin} names a bit that the name of {reg} names too"),
    );

    // An empty name.
    let (mut ir, m, _) = named_seqs();
    let en = ValueId::new(ir.op_results(OpId::new(1)).start);
    let d = ValueId::new(ir.op_results(OpId::new(2)).start);
    let blank = ir
        .add_op(m, OpSpec::Latch { name: "", en, d }, None, None)
        .unwrap();
    bad(&ir, "WRD0121", blank, &format!("{blank} has no name"));

    // A name that does not name the bits of the op: four bits named, eight in the op.
    let (mut ir, m, [reg, ..]) = named_seqs();
    let narrow = ir.intern("q[3:0]");
    ir.ops_attr.set(reg.raw(), [0, narrow]);
    bad(&ir, "WRD0121", reg, "\"q[3:0]\" of");
    bad(&ir, "WRD0121", reg, "does not name its 8 bits");
    let _ = m;

    // A name outside the string pool.
    let (mut ir, _, [reg, ..]) = named_seqs();
    ir.ops_attr.set(reg.raw(), [0, 9_999]);
    bad(&ir, "WRD0121", reg, "is not a string of the pool");

    // The same name in another module is fine; so is the name of a killed op.
    let (mut ir, _, [reg, ..]) = named_seqs();
    let other = ir.add_module("other").unwrap();
    let clk = input(&mut ir, other, "clk", 1);
    let d = input(&mut ir, other, "d", 8);
    ir.add_op(
        other,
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
    ok(&ir);
    ir.ops_alive.set(reg.raw(), false);
    let en = ValueId::new(ir.op_results(OpId::new(1)).start);
    let d = ValueId::new(ir.op_results(OpId::new(2)).start);
    let m = ir.op_module(OpId::new(1));
    ir.add_op(
        m,
        OpSpec::Latch {
            name: "q[7:0]",
            en,
            d,
        },
        None,
        None,
    )
    .unwrap();
}

/// Registers, latches and clock gates named `names`, one op each, in one module; the width of
/// each is the number of bits that its name names.
fn module_with(names: &[(&str, u32)]) -> (WordIr, Vec<OpId>) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let mut ops = Vec::new();
    for (i, (name, width)) in names.iter().enumerate() {
        let d = input(&mut ir, m, &format!("d{i}"), *width);
        ops.push(
            ir.add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap(),
        );
    }
    (ir, ops)
}

#[test]
fn overlapping_sequential_names_are_wrd0121() {
    // Bits 5 and 4 are in both.
    let (ir, ops) = module_with(&[("q[7:4]", 4), ("q[5:2]", 4)]);
    bad(
        &ir,
        "WRD0121",
        ops[1],
        &format!("names a bit that the name of {} names too", ops[0]),
    );
    // A latch of q[3:0] and a register of q[3].
    let (mut ir, ops) = module_with(&[("q[7:4]", 4)]);
    let m = ir.op_module(ops[0]);
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "dl", 4);
    let latch = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "q[3:0]",
                en,
                d,
            },
            None,
            None,
        )
        .unwrap();
    ok(&ir);
    let clk = input(&mut ir, m, "clk2", 1);
    let d1 = input(&mut ir, m, "d1", 1);
    let bit = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q[3]",
                clk,
                d: d1,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    bad(
        &ir,
        "WRD0121",
        bit,
        &format!("names a bit that the name of {latch} names too"),
    );
    // Two scalars of one name, and two pieces of one name that meet.
    let (ir, ops) = module_with(&[("q", 1), ("q", 1)]);
    bad(&ir, "WRD0121", ops[1], "names a bit that the name of");
    let (ir, ops) = module_with(&[("m[1][7:0],m[0][7:0]", 16), ("m[1][0]", 1)]);
    bad(&ir, "WRD0121", ops[1], "names a bit that the name of");
    // Disjoint names and the rows of a matrix are fine.
    let (ir, _) = module_with(&[
        ("q[7:4]", 4),
        ("q[3:0]", 4),
        ("m[3:2][7:0]", 16),
        ("m[1:0][7:0]", 16),
        ("m[3][7:0]", 8),
        ("mem[3][7:4]", 4),
        ("mem[3][3:0]", 4),
        ("a\\[3\\]", 1),
        ("a[3]", 1),
        ("x\\,y[1:0]", 2),
        ("x", 1),
    ]);
    // `m[3:2]` and `m[3]` do overlap: the module above is not fine, so only look at the rest.
    let r = run(&ir, &table(0));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert!(r.diags[0].message.contains("m[3][7:0]"), "{:?}", r.diags);
}

#[test]
fn escaped_characters_in_sequential_names_verify() {
    let (ir, _) = module_with(&[
        ("a\\,b[1:0]", 2),
        ("foo\\[3\\]", 1),
        ("g[1].a\\.b[3:0]", 4),
        ("c,d", 2),
    ]);
    ok(&ir);
}

#[test]
fn an_anchor_is_on_a_source_of_undefined_bits_only() {
    use crate::Anchor;
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let sum = nary(&mut ir, m, OpKind::Add, &[a, a]);
    let u = ir
        .add_op(m, OpSpec::Undef { width: 4 }, None, None)
        .unwrap();
    ir.set_op_anchor(u, Some(Anchor::source(1))).unwrap();
    ok(&ir);
    ir.set_op_anchor(sum, Some(Anchor::source(2))).unwrap();
    let r = run(&ir, &table(0));
    assert_eq!(codes(&r), ["WRD0156"]);
    assert!(
        r.diags[0].message.contains("word.add"),
        "{}",
        r.diags[0].message
    );
}

#[test]
fn an_anchor_key_is_used_by_one_live_op_of_a_module() {
    use crate::{Anchor, Leaf};
    let mut ir = WordIr::new();
    let (m, n) = (ir.add_module("a").unwrap(), ir.add_module("b").unwrap());
    let undef = |ir: &mut WordIr, m, a: Anchor| {
        let u = ir
            .add_op(m, OpSpec::Undef { width: 1 }, None, None)
            .unwrap();
        ir.set_op_anchor(u, Some(a)).unwrap();
        u
    };
    // The same base with another leaf, and the same key in another module, are fine.
    undef(&mut ir, m, Anchor::source(1));
    undef(&mut ir, m, Anchor::source(1).with_leaf(Leaf::High));
    undef(&mut ir, n, Anchor::source(1));
    ok(&ir);
    let twin = undef(&mut ir, m, Anchor::source(1));
    let r = run(&ir, &table(0));
    assert_eq!(codes(&r), ["WRD0157"]);
    assert!(
        r.diags[0].message.contains("anchor 1"),
        "{}",
        r.diags[0].message
    );
    // A killed op holds no key.
    ir.kill_ops(&[twin]).unwrap();
    ok(&ir);
}
