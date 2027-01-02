//! Tests of the text form.

use std::fmt::Write;

use craft_api::diag::{Diagnostic, Location, Severity};
use craft_core::id::DpRegionId;
use craft_db::Db;
use craft_irtext::harness::{check_spans, mutated, runner};
use proptest::prelude::*;

use super::{MAX_CONST_WORDS, MAX_TEXT_BYTES, kind_text, parse, pred_text, print};
use crate::verify::tests::{build, step};
use crate::verify::{VerifyOptions, verify};
use crate::{OpKind, OpSpec, Pred, SrcSpan, ValueId, WordIr};

const BASIC: &str = r#"sc.word 1
dp_region #0 "mac_0"
module "sub" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = add %0, %1 : i8 #0
  output "y" %2
}
module "top" {
  %0 = input "clk" : i1
  %1 = input "x" : i8
  %2 = const 0x2a : i8
  %3 = inst "sub" "u0" (%1, %2) : i8
  %4 = reg "q[7:0]" %0, %3 en %5 rst async %6, %2 : i8 loc "top.sv" 120..131
  %5 = input "en" : i1
  %6 = input "rst" : i1
  output "q" %4
}
"#;

const OPS: &str = r#"sc.word 1
dp_region #0 "mac_0"
module "ops" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "s" : i1
  %3 = input "c" : i4
  %4 = const 0x5 : i8
  %5 = undef : i8
  %6 = add %0, %1, %4 : i8 #0 loc "ops.sv" 10..20
  %7 = sub %0, %1 : i8
  %8 = mul %0, %1 : i8
  %9 = divu %0, %1 : i8
  %10 = divs %0, %1 : i8
  %11 = modu %0, %1 : i8
  %12 = mods %0, %1 : i8
  %13 = neg %0 : i8
  %14 = and %0, %1 : i8
  %15 = or %0, %1 : i8
  %16 = xor %0, %1 : i8
  %17 = not %0 : i8
  %18 = and_r %0 : i1
  %19 = or_r %0 : i1
  %20 = xor_r %0 : i1
  %21 = icmp eq %0, %1 : i1
  %22 = icmp ne %0, %1 : i1
  %23 = icmp ult %0, %1 : i1
  %24 = icmp ule %0, %1 : i1
  %25 = icmp ugt %0, %1 : i1
  %26 = icmp uge %0, %1 : i1
  %27 = icmp slt %0, %1 : i1
  %28 = icmp sle %0, %1 : i1
  %29 = icmp sgt %0, %1 : i1
  %30 = icmp sge %0, %1 : i1
  %31 = shl %0, %1 : i8
  %32 = shru %0, %1 : i8
  %33 = shrs %0, %1 : i8
  %34 = extract %0, 2 : i4
  %35 = concat %3, %3 : i8
  %36 = replicate %3, 3 : i12
  %37 = zext %3 : i8
  %38 = sext %3 : i8
  %39 = mux %2, %0, %1 : i8
  %40 = concat %2, %2 : i2
  %41 = onehot_mux %40, %0, %1 : i8
  %42 = tristate %2, %0 : i8
  %43 = reg "r1[7:0]" %2, %0 : i8
  %44 = reg "r2[7:0]" %2, %0 en %2 : i8
  %45 = reg "r3[7:0]" %2, %0 rst sync %2, %4 : i8
  %46 = reg "r4[7:0]" %2, %0 en %2 rst async %2, %4 : i8
  %47 = latch "l1[7:0]" %2, %0 : i8
  %48 = clock_gate "g1" %2, %2, %2 : i1
  %49 = macc add %0, sub %1 mul %0 shl 1 : i8
  %50 = macc add %3 zext shl 2, sub %3 mul %3 sext, add %2 sext shl 7 : i8
  output "y" %6
  output "z" %39
}
"#;

const INSTS: &str = r#"sc.word 1
module "multi" {
  %0 = input "a" : i8
  %1 = extract %0, 0 : i4
  %2 = extract %0, 4 : i4
  output "lo" %1
  output "hi" %2
  output "all" %0
}
module "zero" {
  %0 = input "a" : i8
}
module "caller" {
  %0 = input "x" : i8
  %1, %2, %3 = inst "multi" "u0" (%0) : i4, i4, i8
  inst "zero" "u1" (%0)
  %4 = zext %1 : i8
  output "o" %4
}
"#;

const FORWARD: &str = r#"sc.word 1
module "fw" {
  %0 = input "clk" : i1
  %1 = input "x" : i8
  %2 = reg "q[7:0]" %0, %3 : i8
  %3 = add %2, %1 : i8
  output "q" %2
}
"#;

const WIDE: &str = r#"sc.word 1
module "wide" {
  %0 = const 0x3fffffffffffffffff : i70
  %1 = const 0x0 : i70
  %2 = const 0x100000000 : i70
  output "w" %0
  output "z" %1
  output "m" %2
}
"#;

const EMPTY: &str = "sc.word 1\nmodule \"empty\" {\n}\n";

const LIBRARY: &str = r#"sc.word 1
library "icg" {
  %0 = input "CLK" : i1
  %1 = input "GATE" : i1
  %2 = output "GCLK" %0, %1 : i1
  %3 = output "Q" : i1
}
module "top" {
  %0 = input "clk" : i1
  %1 = input "en" : i1
  %2, %3 = inst "icg" "g0" (%0, %1) : i1, i1
  output "gclk" %2
}
"#;

const VECTOR_PORTS: &str = r#"sc.word 1
module "v" {
  %0 = input "q" vector : i1
  %1 = input "s" : i1
  %2 = and %0, %1 : i1
  output "o" vector %2
  output "p" %1
}
"#;

const ARRAYS: &str = r#"sc.word 1
module "arrays" {
  %0 = input "a" : i4
  %1 = input "i" : i2
  %2 = input "c" : i1
  %3 = array_create %0, %0, %0 : !array<3 x i4>
  %4 = array_get %3, %1 : i4
  %5 = array_inject %3, %1, %0 : !array<3 x i4>
  %6 = bitcast %5 : i12
  %7 = const 0xfff : !array<3 x i4>
  %8 = freeze %7 : !array<3 x i4>
  %9 = array_get %8, %1 : i4
  %10 = bitcast %0 : !array<1 x i4>
  %11 = reg "q[3:0]" %2, %10 : !array<1 x i4>
  %12 = array_get %11, %1 : i4
  output "g" %4
  output "flat" %6
  output "k" %9
  output "q" %12
}
"#;

const EXTRACTS: &str = r#"sc.word 1
module "extracts" {
  %0 = input "a" : i8
  %1 = input "s" : i3
  %2 = shiftx %0, %1 : i4 anchor 0
  %3 = shiftx %0, %2 : i12
  output "o" %2
  output "p" %3
}
"#;

const MEMORIES: &str = r#"sc.word 1
module "memories" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "d" : i8
  %3 = memory "mem[0:3][7:0]" keep : !array<4 x i8>
  write_port %3, %0, %1, %0, %2, %2 prio 0
  %4 = read_port %3, %1 : i8
  output "r" %4
}
"#;

const EXAMPLES: &[&str] = &[
    BASIC,
    OPS,
    INSTS,
    FORWARD,
    WIDE,
    EMPTY,
    LIBRARY,
    VECTOR_PORTS,
    ARRAYS,
    EXTRACTS,
    MEMORIES,
];

fn read(text: &str) -> Result<(WordIr, Db), Vec<Diagnostic>> {
    let mut db = Db::new();
    let mut t = db.begin();
    let (ir, _) = parse(text, "t.wir", &mut t)?;
    let _ = t.commit("parse");
    Ok((ir, db))
}

/// `print(parse(text))`.
fn round(text: &str) -> String {
    let (ir, db) = read(text).unwrap_or_else(|d| panic!("{d:#?}"));
    print(&ir, &db.snapshot().design)
}

#[test]
fn canonical_examples_round_trip() {
    for t in EXAMPLES {
        assert_eq!(round(t), *t);
    }
}

#[test]
fn every_op_kind_has_an_example() {
    for k in OpKind::ALL {
        let name = kind_text(k);
        assert!(
            EXAMPLES
                .iter()
                .any(|t| t.split_whitespace().any(|w| w == name)),
            "no example for {name}"
        );
    }
    // Every code that names a predicate.
    let preds: Vec<Pred> = (0..).map_while(Pred::from_code).collect();
    assert_eq!(preds.len(), 10);
    for p in preds {
        let name = pred_text(p);
        assert!(
            EXAMPLES
                .iter()
                .any(|t| t.contains(&format!("icmp {name} "))),
            "no example for icmp {name}"
        );
    }
}

/// Adds a callee with `outs % 4` outputs and a caller that instantiates it, with escaped
/// names and source spans.
fn extras(ir: &mut WordIr, name: &str, start: u32, len: u32, outs: u8) {
    let file = format!("f{name}.sv");
    let span = SrcSpan {
        file: &file,
        start,
        end: start + len,
    };
    let callee = ir.add_module(&format!("c{name}")).unwrap();
    let a = ir
        .add_op(
            callee,
            OpSpec::Input {
                name: &format!("a{name}"),
                width: 8,
            },
            None,
            Some(span),
        )
        .unwrap();
    let av = ValueId::new(ir.op_results(a).start);
    for k in 0..outs % 4 {
        let n = format!("o{k}{name}");
        ir.add_op(
            callee,
            OpSpec::Output {
                name: &n,
                value: av,
            },
            None,
            None,
        )
        .unwrap();
    }
    let top = ir.add_module(&format!("u{name}")).unwrap();
    let x = ir
        .add_op(
            top,
            OpSpec::Input {
                name: "x",
                width: 8,
            },
            None,
            None,
        )
        .unwrap();
    let xv = ValueId::new(ir.op_results(x).start);
    let spec = OpSpec::Inst {
        callee,
        name: &format!("i{name}"),
        args: &[xv],
    };
    ir.add_op(top, spec, None, Some(span)).unwrap();
    library(ir, name, top, xv, (start, outs));
}

/// Adds a library module with two inputs and up to three outputs whose dependencies come from
/// the bits of `seed`, and an instance of it in `top`.
fn library(ir: &mut WordIr, name: &str, top: crate::WModuleId, x: ValueId, seed: (u32, u8)) {
    let cell = ir.add_library_module(&format!("l{name}")).unwrap();
    let mut ins = Vec::new();
    for k in 0..2 {
        let n = format!("p{k}{name}");
        let op = ir
            .add_op(cell, OpSpec::Input { name: &n, width: 8 }, None, None)
            .unwrap();
        ins.push(ValueId::new(ir.op_results(op).start));
    }
    for k in 0..(seed.1 % 3) {
        let deps: Vec<ValueId> = ins
            .iter()
            .enumerate()
            .filter(|(i, _)| (seed.0 >> (u32::from(k) * 2 + u32::try_from(*i).unwrap())) & 1 == 1)
            .map(|(_, v)| *v)
            .collect();
        let n = format!("q{k}{name}");
        let spec = OpSpec::LibraryOutput {
            name: &n,
            width: 1 + u32::from(k),
            deps: &deps,
        };
        ir.add_op(cell, spec, None, None).unwrap();
    }
    let spec = OpSpec::Inst {
        callee: cell,
        name: &format!("g{name}"),
        args: &[x, x],
    };
    ir.add_op(top, spec, None, None).unwrap();
}

#[test]
fn generated_ir_round_trips() {
    let strategy = (
        proptest::collection::vec(proptest::collection::vec(step(), 0..40), 1..4),
        "[a-z\"\\\u{a}\u{1}\u{e9} ]{0,6}",
        (0u32..1000, 0u32..1000, any::<u8>()),
    );
    runner(128, 0x0770_7e87)
        .run(&strategy, |(modules, name, (start, len, outs))| {
            let mut ir = build(&modules);
            extras(&mut ir, &name, start, len, outs);
            let mut db = Db::new();
            let mut t = db.begin();
            for i in 0..3 {
                t.add_dp_region(&format!("r{i}"));
            }
            let _ = t.commit("regions");
            let first = print(&ir, &db.snapshot().design);
            let (again, db2) =
                read(&first).map_err(|d| TestCaseError::fail(format!("{d:?}\n{first}")))?;
            prop_assert_eq!(print(&again, &db2.snapshot().design), first);
            Ok(())
        })
        .unwrap();
}

#[test]
fn forward_reference_through_reg() {
    let (ir, _) = read(FORWARD).unwrap();
    let m = ir.modules()[0];
    let ops = ir.ops_of(m);
    // The register reads the value of the add that follows it.
    let reg = ops[2];
    assert_eq!(ir.op_kind(reg), OpKind::Reg);
    assert_eq!(ir.op_args(reg)[1], crate::ValueId::new(3));
    assert_eq!(round(FORWARD), FORWARD);
}

#[test]
fn escaped_names_round_trip() {
    let name = "q\"\\\né\u{1}";
    let out_name = "o\t\u{7f}";
    let mut ir = WordIr::new();
    let m = ir.add_module(name).unwrap();
    let i = ir
        .add_op(m, OpSpec::Input { name, width: 4 }, None, None)
        .unwrap();
    let v = crate::ValueId::new(ir.op_results(i).start);
    ir.add_op(
        m,
        OpSpec::Output {
            name: out_name,
            value: v,
        },
        None,
        None,
    )
    .unwrap();
    let db = Db::new();
    let text = print(&ir, &db.snapshot().design);
    assert!(text.contains(r#""q\"\\\né\x01""#), "{text}");
    assert!(text.contains(r#"output "o\x09\x7f""#), "{text}");
    let (back, db2) = read(&text).unwrap();
    assert_eq!(back.module_name(back.modules()[0]), name);
    let ops = back.ops_of(back.modules()[0]);
    assert_eq!(back.str(crate::StrId::new(back.op_attr(ops[0])[0])), name);
    assert_eq!(
        back.str(crate::StrId::new(back.op_attr(ops[1])[0])),
        out_name
    );
    assert_eq!(print(&back, &db2.snapshot().design), text);
}

#[test]
fn wide_constant_round_trips() {
    let (ir, _) = read(WIDE).unwrap();
    let op = ir.ops_of(ir.modules()[0])[0];
    let b = ir.const_bits(op);
    assert_eq!(b.width(), 70);
    assert_eq!(b.words(), [u32::MAX, u32::MAX, 0x3f]);
    assert_eq!(round(WIDE), WIDE);
}

#[test]
fn zero_output_inst_round_trips() {
    let (ir, _) = read(INSTS).unwrap();
    let caller = ir.modules()[2];
    let inst = ir
        .ops_of(caller)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Inst)
        .nth(1)
        .unwrap();
    assert!(ir.op_results(inst).is_empty());
    assert!(round(INSTS).contains("\n  inst \"zero\" \"u1\" (%0)\n"));
}

#[test]
fn multi_output_inst_round_trips() {
    let (ir, _) = read(INSTS).unwrap();
    let caller = ir.modules()[2];
    let inst = ir.ops_of(caller)[1];
    assert_eq!(ir.op_results(inst).len(), 3);
    assert!(round(INSTS).contains("%1, %2, %3 = inst \"multi\" \"u0\" (%0) : i4, i4, i8"));
}

#[test]
fn empty_module_round_trips() {
    let (ir, _) = read(EMPTY).unwrap();
    assert_eq!(ir.modules().len(), 1);
    assert_eq!(round(EMPTY), EMPTY);
}

#[test]
fn library_module_round_trips() {
    let (ir, _) = read(LIBRARY).unwrap();
    let libs: Vec<bool> = ir.modules().iter().map(|m| ir.is_library(*m)).collect();
    assert_eq!(libs, [true, false]);
    assert_eq!(round(LIBRARY), LIBRARY);
    // The library module comes after its instance in the text: names resolve in two passes.
    let (ir, _) = read(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i1\n  %1 = inst \"c\" \"u\" (%0) : i2\n  output \"y\" %1\n}\nlibrary \"c\" {\n  %0 = input \"A\" : i1\n  %1 = output \"Y\" : i2\n}\n",
    )
    .unwrap();
    assert!(ir.is_library(ir.modules()[1]));
}

#[test]
fn library_module_errors_have_spans() {
    let lib = |body: &str| format!("sc.word 1\nlibrary \"c\" {{\n{body}}}\n");
    // A library output has a result and a type.
    check(
        &lib("  output \"Y\"\n"),
        "WRD0201",
        "output \"Y\"",
        "this op makes 1 result",
    );
    // An output of an ordinary module keeps its operand.
    check(
        "sc.word 1\nmodule \"m\" {\n  %0 = output \"Y\" : i1\n}\n",
        "WRD0201",
        ":",
        "expected a value such as `%0`",
    );
    // A body op is a verifier error: `WRD0118`.
    let d = fails(&lib("  %0 = const 0x1 : i1\n"));
    assert_eq!(d[0].code().as_str(), "WRD0118", "{d:?}");
    assert!(d[0].message.contains("library module"), "{}", d[0].message);
    // An operand that is no input, or one that is not after the previous one, is `WRD0119`.
    for body in [
        "  %0 = input \"A\" : i1\n  %1 = output \"Y\" %1 : i1\n",
        "  %0 = input \"A\" : i1\n  %1 = input \"B\" : i1\n  %2 = output \"Y\" %1, %0 : i1\n",
    ] {
        let d = fails(&lib(body));
        let bad = d.iter().find(|x| x.code().as_str() == "WRD0119");
        let bad = bad.unwrap_or_else(|| panic!("{d:?}"));
        assert!(bad.message.contains("library module c"), "{}", bad.message);
    }
}

fn module(body: &str) -> String {
    format!("sc.word 1\nmodule \"m\" {{\n{body}}}\n")
}

/// Parses `text` and returns the diagnostics of its failure.
fn fails(text: &str) -> Vec<Diagnostic> {
    let mut db = Db::new();
    let mut t = db.begin();
    match parse(text, "t.wir", &mut t) {
        Ok(_) => panic!("parsed:\n{text}"),
        Err(d) => d,
    }
}

/// Checks the first diagnostic and the span of every diagnostic.
fn check(text: &str, code: &str, want: &str, msg: &str) {
    let diags = fails(text);
    for d in &diags {
        assert_eq!(d.locations.len(), 1, "expected one span in {d:?}\n{text}");
    }
    check_spans(
        &diags,
        "t.wir",
        text.len(),
        &[
            "WRD0201", "WRD0202", "WRD0203", "WRD0204", "WRD0205", "WRD0206", "WRD0207", "WRD0115",
        ],
    );
    let d = &diags[0];
    assert_eq!(d.code().as_str(), code, "{text}\n{diags:#?}");
    assert!(
        d.message.contains(msg),
        "{msg:?} not in {:?}\n{text}",
        d.message
    );
    let Location::Span { start, end, .. } = &d.locations[0] else {
        unreachable!()
    };
    if want.is_empty() {
        assert_eq!(
            craft_api::diag::text_index(*start),
            text.len(),
            "{text}\n{d:?}"
        );
    } else {
        assert_eq!(
            &text[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)],
            want,
            "{text}\n{d:?}"
        );
        if ["%a", "#0", "\"m\""].contains(&want) && code == "WRD0203" {
            // A duplicate is reported at its second definition.
            let last = text.match_indices(want).last().unwrap().0;
            assert_eq!(craft_api::diag::text_index(*start), last, "{text}\n{d:?}");
        }
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "one row per case")]
fn parse_errors_have_spans() {
    let table: Vec<(String, &str, &str, &str)> = vec![
        (
            module("  %0 = input \"a\" : i8 junk\n"),
            "WRD0201",
            "junk",
            "expected the end of the line",
        ),
        (
            "sc.word 1\n?\n".into(),
            "WRD0201",
            "?",
            "unexpected character",
        ),
        (
            module("  %0 = input \"a\" : i8\n  output \"y\" %x\n"),
            "WRD0202",
            "%x",
            "`%x` is not defined in module \"m\"",
        ),
        (
            module("  %0 = input \"a\" : i8\n  inst \"nope\" \"u\" (%0)\n"),
            "WRD0202",
            "\"nope\"",
            "there is no module \"nope\"",
        ),
        (
            module("  %0 = input \"a\" : i8 #3\n"),
            "WRD0202",
            "#3",
            "region #3 is not declared",
        ),
        (
            module("  %a = input \"a\" : i8\n  %a = input \"b\" : i8\n"),
            "WRD0203",
            "%a",
            "`%a` is defined twice",
        ),
        (
            "sc.word 1\ndp_region #0 \"a\"\ndp_region #0 \"b\"\n".into(),
            "WRD0203",
            "#0",
            "region #0 is declared twice",
        ),
        (
            "sc.word 1\nmodule \"m\" {\n}\nmodule \"m\" {\n}\n".into(),
            "WRD0203",
            "\"m\"",
            "module \"m\" is defined twice",
        ),
        (
            "sc.word 1\ndp_region #0 \"a\"\nmodule \"m\" {\n}\n".into(),
            "WRD0207",
            "#0",
            "region #0 is declared and no op uses it",
        ),
        (
            "sc.word 2\n".into(),
            "WRD0204",
            "2",
            "version 2 is not supported",
        ),
        (
            "module \"m\" {\n}\n".into(),
            "WRD0204",
            "module",
            "must start with `sc.word 1`",
        ),
        ("sc.word\n".into(), "WRD0204", "\n", "version is missing"),
        (
            module("  %0 = const 0x100 : i8\n"),
            "WRD0115",
            "0x100",
            "constant 0x100 does not fit its width of 8 bits",
        ),
        (
            module("  %0 = input \"a\\q\" : i8\n"),
            "WRD0201",
            "\\q",
            "unknown escape",
        ),
        (
            module("  %0 = input \"a\\x80\" : i8\n"),
            "WRD0201",
            "\\x80",
            "control characters",
        ),
        (
            module("  %0 = input \"a : i8\n"),
            "WRD0201",
            "\"",
            "unterminated string",
        ),
        (
            module("  %0 = frob %0 : i8\n"),
            "WRD0201",
            "frob",
            "expected an op name",
        ),
        (
            module("  %0, %1 = input \"a\" : i8\n"),
            "WRD0201",
            "%0, %1 = input \"a\"",
            "the line names 2",
        ),
        (
            module("  %0 = input \"a\"\n"),
            "WRD0201",
            "\n",
            "expected `:` and the result types",
        ),
        (
            module("  %0 = input \"a\" : i8, i8\n"),
            "WRD0201",
            "%0 = input \"a\" : i8, i8",
            "names 1 results and 2 types",
        ),
        (
            module("  %0 = add : i8\n"),
            "WRD0201",
            ":",
            "expected a value",
        ),
        (
            "sc.word 1\nmodule \"m\" {\n".into(),
            "WRD0201",
            "",
            "not closed",
        ),
        (
            module("  %0 = const 0x : i8\n"),
            "WRD0201",
            "0x",
            "no hex digits",
        ),
        (
            module("  %0 = input \"a\" : j8\n"),
            "WRD0201",
            "j8",
            "expected a type",
        ),
        (
            module("  %0 = icmp zz %0, %0 : i1\n"),
            "WRD0201",
            "zz",
            "expected a predicate",
        ),
        (
            module("  %0 = input \"a\" : i0\n"),
            "WRD0206",
            "i0",
            "between 1 and 16777216",
        ),
        (
            module("  %0 = input \"a\" : i16777217\n"),
            "WRD0206",
            "i16777217",
            "between 1 and 16777216",
        ),
        (
            module("  %0 = input \"a\" : i99999999999\n"),
            "WRD0206",
            "i99999999999",
            "between 1 and 16777216",
        ),
    ];
    for (text, code, want, msg) in table {
        check(&text, code, want, msg);
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "one row per case")]
fn only_the_canonical_form_is_accepted() {
    let table: Vec<(String, &str, &str)> = vec![
        // Spaces.
        (
            "sc.word 1\nmodule \"m\" {\n\t%0 = input \"a\" : i8\n}\n".into(),
            "\t",
            "unexpected character",
        ),
        (
            module(" %0 = input \"a\" : i8\n"),
            "%0",
            "expected 2 spaces",
        ),
        (
            module("    %0 = input \"a\" : i8\n"),
            "%0",
            "expected 2 spaces",
        ),
        (
            module("  %0 =  input \"a\" : i8\n"),
            "input",
            "expected 1 spaces",
        ),
        (
            module("  %0 = input \"a\" : i8 \n"),
            "\n",
            "expected 0 spaces",
        ),
        (
            module("  %0 = input \"a\" : i8\n  %1 = add %0 , %0 : i8\n"),
            ",",
            "expected 0 spaces",
        ),
        (
            module("  %0 = input \"a\" : i8\n  %1 = add %0,%0 : i8\n"),
            "%0",
            "expected 1 spaces",
        ),
        (
            "sc.word 1\nmodule \"m\"  {\n}\n".into(),
            "{",
            "expected 1 spaces",
        ),
        (
            "sc.word 1\nmodule \"m\" {\n }\n".into(),
            "}",
            "expected 0 spaces",
        ),
        ("sc.word  1\n".into(), "1", "expected 1 spaces"),
        (
            module("  %0 = input \"a\" : i8\n  inst \"m\" \"u\" ( %0)\n"),
            "%0",
            "expected 0 spaces",
        ),
        // Lines.
        (
            module("\n  %0 = input \"a\" : i8\n"),
            "\n",
            "blank lines are not allowed",
        ),
        (
            "sc.word 1\n\nmodule \"m\" {\n}\n".into(),
            "\n",
            "blank lines are not allowed",
        ),
        (
            "sc.word 1\nmodule \"m\" {\n}".into(),
            "",
            "must end with a newline",
        ),
        ("sc.word 1\r\n".into(), "\r", "unexpected character"),
        (
            "sc.word 1\nmodule \"m\" {\n}\ndp_region #0 \"a\"\n".into(),
            "dp_region",
            "come before the modules",
        ),
        // Numbers.
        (module("  %0 = const 0x2A : i8\n"), "A", "expected `:`"),
        (module("  %0 = const 0xAB : i8\n"), "0x", "no hex digits"),
        (
            module("  %0 = const 0x02a : i8\n"),
            "0x02a",
            "no leading zeros",
        ),
        (
            module("  %0 = const 0x00 : i8\n"),
            "0x00",
            "no leading zeros",
        ),
        (
            module("  %0 = input \"a\" : i8\n  %1 = extract %0, 02 : i4\n"),
            "02",
            "no leading zeros",
        ),
        (
            module("  %0 = input \"a\" : i08\n"),
            "i08",
            "no leading zeros",
        ),
        (
            module("  %0 = input \"a\" : i8 #00\n"),
            "#00",
            "no leading zeros",
        ),
        // Strings.
        (
            module("  %0 = input \"\\x41\" : i8\n"),
            "\\x41",
            "control characters",
        ),
        (
            module("  %0 = input \"\\x0a\" : i8\n"),
            "\\x0a",
            "control characters",
        ),
        (
            module("  %0 = input \"\\x0A\" : i8\n"),
            "\\x0A",
            "control characters",
        ),
        (
            module("  %0 = input \"\\x1F\" : i8\n"),
            "\\x1F",
            "control characters",
        ),
        (
            module("  %0 = input \"\u{1}\" : i8\n"),
            "\u{1}",
            "must be written as",
        ),
    ];
    for (text, want, msg) in table {
        check(&text, "WRD0201", want, msg);
    }
}

#[test]
fn empty_text_is_wrd0204() {
    let d = fails("");
    assert_eq!(d[0].code().as_str(), "WRD0204");
    assert_eq!(
        d[0].locations[0],
        Location::Span {
            file: "t.wir".into(),
            start: 0,
            end: 0
        }
    );
}

#[test]
fn parse_runs_verifier() {
    let text = module("  %0 = input \"a\" : i8\n  %1 = input \"b\" : i4\n  %2 = add %0, %1 : i8\n");
    let diags = fails(&text);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code().as_str(), "WRD0101");
    assert!(
        diags[0].message.contains("word.add"),
        "{}",
        diags[0].message
    );
}

const SELECT: &str = "  %0 = input \"a\" : i8\n  %1 = input \"b\" : i8\n";

#[test]
fn success_returns_notes_and_warnings() {
    // A select the structural prover cannot decide: note WRD0110.
    let text = module(&format!(
        "{SELECT}  %2 = input \"s\" : i2\n  %3 = onehot_mux %2, %0, %1 : i8\n"
    ));
    let mut db = Db::new();
    let mut t = db.begin();
    let (_, diags) = parse(&text, "t.wir", &mut t).unwrap();
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code().as_str(), "WRD0110");
    assert_eq!(diags[0].severity(), Severity::Note);
    // A constant select with no bit set: warning WRD0111.
    let text = module(&format!(
        "{SELECT}  %2 = const 0x0 : i2\n  %3 = onehot_mux %2, %0, %1 : i8\n"
    ));
    let mut t = db.begin();
    let (_, diags) = parse(&text, "t.wir", &mut t).unwrap();
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code().as_str(), "WRD0111");
    assert_eq!(diags[0].severity(), Severity::Warning);
    // A clean text gives none.
    let mut t = db.begin();
    assert_eq!(parse(FORWARD, "t.wir", &mut t).unwrap().1, vec![]);
}

#[test]
fn failure_returns_notes_too() {
    let text = module(&format!(
        "{SELECT}  %2 = input \"s\" : i2\n  %3 = onehot_mux %2, %0, %1 : i8\n  %4 = input \"c\" : i4\n  %5 = add %0, %4 : i8\n"
    ));
    let codes: Vec<String> = fails(&text)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert_eq!(codes, ["WRD0101", "WRD0110"]);
}

#[test]
fn failed_parse_creates_no_regions() {
    let head = "sc.word 1\ndp_region #0 \"a\"\n";
    let cases = [
        // Syntax.
        (format!("{head}?\n"), "WRD0201"),
        // An unknown name.
        (
            format!("{head}module \"m\" {{\n  %0 = input \"a\" : i8 #0\n  output \"y\" %x\n}}\n"),
            "WRD0202",
        ),
        // The verifier fails and the region is declared and used.
        (
            format!(
                "{head}module \"m\" {{\n  %0 = input \"a\" : i8 #0\n  %1 = input \"b\" : i4\n  %2 = add %0, %1 : i8\n}}\n"
            ),
            "WRD0101",
        ),
    ];
    for (text, code) in cases {
        let mut db = Db::new();
        let mut t = db.begin();
        let d = parse(&text, "t.wir", &mut t).unwrap_err();
        assert_eq!(d[0].code().as_str(), code, "{d:?}");
        assert_eq!(t.design().dp_regions.len(), 0, "{code}");
    }
}

#[test]
fn regions_follow_the_existing_ones() {
    let text = format!(
        "sc.word 1\ndp_region #7 \"a\"\n{}",
        module("  %0 = input \"a\" : i8 #7\n")
            .split_once('\n')
            .unwrap()
            .1
    );
    let mut db = Db::new();
    let mut t = db.begin();
    t.add_dp_region("before");
    let (ir, _) = parse(&text, "t.wir", &mut t).unwrap();
    assert_eq!(t.design().dp_regions.len(), 2);
    let op = ir.ops_of(ir.modules()[0])[0];
    assert_eq!(ir.op_dp_region(op), Some(DpRegionId::new(1)));
    let r = verify(
        &ir,
        &t.design().dp_regions,
        &VerifyOptions::structural(1000),
    );
    assert!(r.diags.is_empty(), "{:?}", r.diags);
}

#[test]
fn parse_after_dropped_region_uses_real_ids() {
    let text = format!(
        "sc.word 1\ndp_region #0 \"a\"\n{}",
        module("  %0 = input \"a\" : i8 #0\n")
            .split_once('\n')
            .unwrap()
            .1
    );
    let mut db = Db::new();
    let mut t = db.begin();
    t.add_dp_region("x");
    drop(t);
    let mut t = db.begin();
    let (ir, _) = parse(&text, "t.wir", &mut t).unwrap();
    let op = ir.ops_of(ir.modules()[0])[0];
    let real = ir.op_dp_region(op).unwrap();
    assert_eq!(real, DpRegionId::new(1));
    let _ = t.commit("parse");
    let design = &db.snapshot().design;
    assert!(design.dp_regions.alive.get(real.raw()).to_owned());
    let r = verify(&ir, &design.dp_regions, &VerifyOptions::structural(1000));
    assert!(r.diags.is_empty(), "{:?}", r.diags);
}

#[test]
fn limits_are_wrd0205() {
    // Eight constants of the largest width fill the budget, the ninth does not.
    let mut body = String::new();
    for i in 0..=MAX_CONST_WORDS / (1 << 19) {
        let _ = writeln!(body, "  %{i} = const 0x0 : i16777216");
    }
    let d = fails(&module(&body));
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "WRD0205");
    assert!(d[0].message.contains("words"), "{}", d[0].message);
    // The guard on the length, without a text of the size of the cap.
    assert!(super::parse::check_size(MAX_TEXT_BYTES, "t").is_ok());
    let d = super::parse::check_size(MAX_TEXT_BYTES + 1, "t").unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code().as_str(), "WRD0205");
    assert!(d[0].message.contains("bytes"), "{}", d[0].message);
    assert!(
        MAX_TEXT_BYTES < u32::MAX as usize,
        "an offset of a text at the cap must fit a span"
    );
}

const INSERTS: &[&str] = &[
    "{", "}", "(", ")", ":", ",", "\"", "%", "#", "..", "\n", "0x", "\\", "module", "loc", "i8",
];

/// An example with up to 8 byte edits.
fn mutated_examples() -> impl Strategy<Value = Vec<u8>> {
    mutated(EXAMPLES, INSERTS)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn random_bytes_never_panic(d in prop::collection::vec(any::<u8>(), 0..4096)) {
        crate::fuzz::text(&d);
    }

    #[test]
    fn random_bytes_after_a_header_never_panic(d in prop::collection::vec(any::<u8>(), 0..4096)) {
        let mut v = b"sc.word 1\nmodule \"m\" {\n  ".to_vec();
        v.extend(d);
        crate::fuzz::text(&v);
    }

    #[test]
    fn mutated_examples_never_panic(d in mutated_examples()) {
        crate::fuzz::text(&d);
    }
}

#[test]
fn sequential_ops_carry_their_names_in_the_text() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  %2 = reg \"cnt[15:8]\" %0, %1 : i8\n  %3 = latch \"hold[0:7]\" %0, %1 : i8\n  %4 = clock_gate \"icg\" %0, %0, %0 : i1\n  output \"o\" %2\n}\n";
    let (ir, _) = read(text).unwrap();
    let m = ir.modules()[0];
    let ops = ir.ops_of(m);
    let names: Vec<&str> = ops[2..5]
        .iter()
        .map(|o| ir.str(crate::StrId::new(ir.op_attr(*o)[1])))
        .collect();
    assert_eq!(names, ["cnt[15:8]", "hold[0:7]", "icg"]);
    assert_eq!(round(text), text);
    // A register without a name is a syntax error.
    let bad = text.replace("reg \"cnt[15:8]\" ", "reg ");
    let d = read(&bad).unwrap_err();
    assert_eq!(d[0].code().as_str(), "WRD0201");
}

/// A verifier diagnostic points at the source span of the op (`top.sv`), not at the text, so
/// the fuzz entry must not hold it to the file name of the text.
#[test]
fn verifier_spans_name_the_source_file_not_the_text() {
    let text = module(
        "  %0 = input \"a\" : i8\n  %1 = input \"b\" : i4\n  %2 = add %0, %1 : i8 loc \"top.sv\" 3..9\n",
    );
    let d = fails(&text);
    assert!(
        d.iter().any(|d| d.locations.iter().any(|l| matches!(
            l,
            Location::Span { file, .. } if file == "top.sv"
        ))),
        "{d:?}"
    );
    crate::fuzz::text(text.as_bytes());
}

#[test]
fn a_word_cycle_without_an_instance_is_wrd0104_also_when_no_bit_loops() {
    // %1 is the low nibble of %2 and %2 is {%1, %0}: bit by bit %1 is %0, but the word graph
    // of the module has a cycle and no instance is on it.
    let text = "sc.word 1\nmodule \"m\" {\n  %0 = input \"a\" : i4\n  %1 = extract %2, 0 : i4\n  %2 = concat %1, %0 : i8\n  output \"y\" %2\n}\n";
    let d = fails(text);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "WRD0104");
    assert!(
        d[0].message.contains("combinational cycle in m"),
        "{}",
        d[0].message
    );
}

#[test]
fn the_vector_mark_of_a_port_is_read_printed_and_kept_apart_from_the_index() {
    let (ir, _) = read(VECTOR_PORTS).unwrap();
    let ops: Vec<_> = ir.modules().iter().flat_map(|m| ir.ops_of(*m)).collect();
    let marked: Vec<(String, bool)> = ops
        .iter()
        .filter(|o| matches!(ir.op_kind(**o), OpKind::Input | OpKind::Output))
        .map(|o| {
            let name = ir.str(crate::StrId::new(ir.op_attr(*o)[0])).to_owned();
            (name, ir.port_is_vector(*o))
        })
        .collect();
    assert_eq!(
        marked,
        [
            ("q".to_owned(), true),
            ("s".to_owned(), false),
            ("o".to_owned(), true),
            ("p".to_owned(), false)
        ]
    );
    // The port index is the place in the order, with or without the mark.
    let s = ops
        .iter()
        .find(|o| ir.str(crate::StrId::new(ir.op_attr(**o)[0])) == "s")
        .unwrap();
    assert_eq!(ir.op_attr(*s)[1], 1);
}

#[test]
fn the_vector_mark_of_an_inout_port_is_read_and_printed() {
    let text = "sc.word 1\nmodule \"m\" {\n  %0 = input \"a\" : i1\n  output \"y\" %0\n  inout \"pad\" vector : i1\n  inout \"io\" : i1\n  inout \"bus\" : i4\n  attach \"pad\" port \"pad\" 0..1\n  attach \"io\" port \"io\" 0..1\n  attach \"bus\" port \"bus\" 0..4\n}\n";
    let (ir, _) = read(text).unwrap_or_else(|d| panic!("{d:?}"));
    let m = ir.modules()[0];
    let ports: Vec<(&str, u32, bool)> = ir
        .inout_ports(m)
        .iter()
        .map(|p| (p.name, p.width, p.vector))
        .collect();
    assert_eq!(
        ports,
        [("pad", 1, true), ("io", 1, false), ("bus", 4, false)]
    );
    // The text prints as it was read, and the copy keeps the mark.
    assert_eq!(round(text), text);
    let copy = ir.compacted().unwrap();
    assert!(copy.inout_ports(copy.modules()[0])[0].vector);
    // A mark on a wide inout port is `WRD0109`.
    let d = fails(&text.replace("inout \"bus\" : i4", "inout \"bus\" vector : i4"));
    assert!(d.iter().any(|x| x.code().as_str() == "WRD0109"), "{d:?}");
}

#[test]
fn a_vector_mark_on_a_wide_port_is_wrd0109() {
    let d = fails(&module(
        "  %0 = input \"a\" vector : i8\n  output \"y\" vector %0\n",
    ));
    let bad = d.iter().find(|x| x.code().as_str() == "WRD0109");
    let bad = bad.unwrap_or_else(|| panic!("{d:?}"));
    assert!(
        bad.message.contains("is not one bit wide"),
        "{}",
        bad.message
    );
}

#[test]
fn an_anchor_the_reader_cannot_keep_is_a_syntax_error() {
    let text =
        |tail: &str| format!("sc.word 1\nmodule \"m\" {{\n  %0 = undef : i1 anchor {tail}\n}}\n");
    // The base is below 4294967295 and the number of a padding op is below 2147483648.
    for (tail, at, msg) in [
        (
            "4294967295",
            "4294967295",
            "the base of an anchor is below 4294967295",
        ),
        (
            "1 pad 2147483648",
            "2147483648",
            "the number of a padding op is below 2147483648",
        ),
    ] {
        check(&text(tail), "WRD0201", at, msg);
    }
    // The limits themselves read, and so does every form of a leaf.
    for ok in ["4294967294", "0 high", "0 op", "0 pad 2147483647"] {
        assert!(parse_text_ok(&text(ok)), "{ok}");
    }
}

fn parse_text_ok(text: &str) -> bool {
    let mut db = Db::new();
    let mut txn = db.begin();
    parse(text, "t.wir", &mut txn).is_ok()
}
