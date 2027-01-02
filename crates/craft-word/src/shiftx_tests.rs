//! Tests of the extract at a computed start: the builder, the verifier, the evaluator, the text
//! form, the key of the numbering and the stage rule.

#![allow(
    clippy::many_single_char_names,
    clippy::unwrap_used,
    reason = "test code: a is the operand, s the start, e the extract; a failed unwrap is the failure"
)]

use craft_api::diag::Diagnostic;
use craft_db::Db;
use craft_db::tables::DpRegionTable;

use crate::codes::{WRD0140, WRD0156};
use crate::eval::{Val, eval_comb};
use crate::verify::{Stage, VerifyOptions, check_stage, verify};
use crate::{Bits, OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr};

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    val(ir, op)
}

fn verified(ir: &WordIr) -> Vec<Diagnostic> {
    verify(
        ir,
        &DpRegionTable::default(),
        &VerifyOptions::structural(1000),
    )
    .diags
}

fn bits(width: u32, v: u64) -> Bits {
    Bits::from_u64(width, v).unwrap()
}

fn eval_one(ir: &WordIr, m: WModuleId, free: &[(ValueId, Bits)], v: ValueId) -> Val {
    let all = eval_comb(ir, m, free).unwrap();
    all.into_iter().find(|(x, _)| *x == v).unwrap().1
}

/// `top` with an 8-bit `a`, a start `s` of `sw` bits and the extract `e` of `n` bits.
fn module(sw: u32, n: u32) -> (WordIr, WModuleId, ValueId, ValueId, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let s = input(&mut ir, m, "s", sw);
    let op = ir
        .add_op(
            m,
            OpSpec::Shiftx {
                a,
                start: s,
                width: n,
            },
            None,
            None,
        )
        .unwrap();
    let e = val(&ir, op);
    (ir, m, a, s, e)
}

#[test]
fn the_extract_reads_the_bits_from_the_start_and_leaves_the_rest_free() {
    // The start has 4 bits, so it takes values inside and past the 8 bits of the operand; the
    // result has 3 bits, so starts 6 and 7 read one and two bits past the top.
    let (ir, m, a, s, e) = module(4, 3);
    assert_eq!(verified(&ir), vec![]);
    for av in 0..256u64 {
        for sv in 0..16u64 {
            let free = [(a, bits(8, av)), (s, bits(4, sv))];
            let v = eval_one(&ir, m, &free, e);
            for j in 0..3u64 {
                let cared = (v.care.words()[0] >> j) & 1 == 1;
                assert_eq!(cared, sv + j < 8, "a={av:#x} s={sv} bit {j}");
                if cared {
                    assert_eq!(
                        (u64::from(v.bits.words()[0]) >> j) & 1,
                        (av >> (sv + j)) & 1,
                        "a={av:#x} s={sv} bit {j}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_start_that_is_not_defined_or_is_wider_than_the_operand_gives_free_bits() {
    // A 40-bit start: only the low bits matter for a start in range, and a high bit makes the
    // start past the operand.
    let (ir, m, a, s, e) = module(40, 2);
    let free = [(a, bits(8, 0xA5)), (s, bits(40, 3))];
    let v = eval_one(&ir, m, &free, e);
    assert_eq!(v.care.words()[0], 3);
    assert_eq!(v.bits.words()[0], (0xA5 >> 3) & 3);
    let big = [(a, bits(8, 0xA5)), (s, bits(40, 1 << 33))];
    let v = eval_one(&ir, m, &big, e);
    assert_eq!(v.care.words()[0], 0, "a start of 2^33 is past the operand");
    // The quotient by zero has no defined bit: a start with no care.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let z = input(&mut ir, m, "z", 3);
    let q = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::DivU,
                args: &[z, z],
            },
            None,
            None,
        )
        .unwrap();
    let q = val(&ir, q);
    let e = ir
        .add_op(
            m,
            OpSpec::Shiftx {
                a,
                start: q,
                width: 2,
            },
            None,
            None,
        )
        .unwrap();
    let e = val(&ir, e);
    let v = eval_one(&ir, m, &[(a, bits(8, 0xFF)), (z, bits(3, 0))], e);
    assert_eq!(v.care.words()[0], 0, "an unknown start reads no bit");
}

#[test]
fn the_builder_and_the_verifier_check_the_widths() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let s = input(&mut ir, m, "s", 3);
    // No width.
    assert!(
        ir.add_op(
            m,
            OpSpec::Shiftx {
                a,
                start: s,
                width: 0
            },
            None,
            None
        )
        .is_err()
    );
    // A result wider than the operand is allowed: the extra bits are free.
    let wide = ir
        .add_op(
            m,
            OpSpec::Shiftx {
                a,
                start: s,
                width: 20,
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(ir.value_width(val(&ir, wide)), 20);
    assert_eq!(verified(&ir), vec![]);
}

#[test]
fn an_anchor_is_allowed_on_the_extract_and_the_text_form_round_trips() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i8\n  %1 = input \"s\" : i3\n  %2 = shiftx %0, %1 : i4 anchor 7\n  output \"o\" %2\n}\n";
    let parse = |src: &str| {
        let mut db = Db::new();
        let mut t = db.begin();
        crate::parse(src, "t.wir", &mut t).unwrap().0
    };
    let ir = parse(text);
    assert_eq!(verified(&ir), vec![]);
    let db = Db::new();
    assert_eq!(crate::print(&ir, &db.snapshot().design), text);
    // An anchor on an op that is no source of free bits is still `WRD0156`.
    let bad = text.replace("%1 = input \"s\" : i3", "%1 = input \"s\" : i3 anchor 1");
    let mut db = Db::new();
    let mut t = db.begin();
    let ds = crate::parse(&bad, "t.wir", &mut t).unwrap_err();
    assert!(ds.iter().any(|d| *d.code() == WRD0156), "{ds:?}");
}

#[test]
fn the_stage_after_expand_shiftx_refuses_the_op_and_the_stage_before_allows_it() {
    let (ir, _, _, _, _) = module(3, 2);
    let codes = |st| -> Vec<_> {
        check_stage(&ir, st)
            .into_iter()
            .map(|d| (d.code().clone(), d.message.clone()))
            .collect()
    };
    assert_eq!(codes(Stage::Expand), vec![]);
    for st in [Stage::ExpandShiftx, Stage::RefineUndef] {
        let got = codes(st);
        assert_eq!(got.len(), 1, "{st:?}");
        assert_eq!(got[0].0, WRD0140);
        assert!(got[0].1.contains("shiftx"), "{}", got[0].1);
    }
}

#[test]
fn two_extracts_with_equal_operands_are_one_value_and_a_start_or_width_makes_two() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 8);
    let s = input(&mut ir, m, "s", 3);
    let t = input(&mut ir, m, "t", 3);
    let mk = |ir: &mut WordIr, start, width| {
        let op = ir
            .add_op(m, OpSpec::Shiftx { a, start, width }, None, None)
            .unwrap();
        val(ir, op)
    };
    let (e1, e2, e3, e4) = (
        mk(&mut ir, s, 2),
        mk(&mut ir, s, 2),
        mk(&mut ir, t, 2),
        mk(&mut ir, s, 3),
    );
    let key = |v: ValueId| crate::ValueKey::of(&ir, ir.value_op(v), &|x| x.raw());
    assert!(key(e1).is_some());
    assert_eq!(key(e1), key(e2));
    assert_ne!(key(e1), key(e3));
    assert_ne!(key(e1), key(e4));
}
