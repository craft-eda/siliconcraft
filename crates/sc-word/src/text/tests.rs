//! Tests of the text form.

use std::fmt::Write;

use proptest::prelude::*;
use sc_api::diag::{Diagnostic, Location};
use sc_db::Db;

use super::{MAX_CONST_WORDS, MAX_TEXT_BYTES, kind_text, parse, print};
use crate::verify::tests::{build, step};
use crate::{OpKind, OpSpec, Pred, WordIr};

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
  %4 = reg %0, %3 en %5 rst async %6, %2 : i8 loc "top.sv" 120..131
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
  %5 = dontcare : i8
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
  %34 = slice %0, 2 : i4
  %35 = concat %3, %3 : i8
  %36 = replicate %3, 3 : i12
  %37 = zext %3 : i8
  %38 = sext %3 : i8
  %39 = mux %2, %0, %1 : i8
  %40 = concat %2, %2 : i2
  %41 = onehot_mux %40, %0, %1 : i8
  %42 = tristate %2, %0 : i8
  %43 = reg %2, %0 : i8
  %44 = reg %2, %0 en %2 : i8
  %45 = reg %2, %0 rst sync %2, %4 : i8
  %46 = reg %2, %0 en %2 rst async %2, %4 : i8
  %47 = latch %2, %0 : i8
  %48 = clock_gate %2, %2, %2 : i1
  output "y" %6
  output "z" %39
}
"#;

const INSTS: &str = r#"sc.word 1
module "multi" {
  %0 = input "a" : i8
  %1 = slice %0, 0 : i4
  %2 = slice %0, 4 : i4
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
  %2 = reg %0, %3 : i8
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

const EXAMPLES: &[&str] = &[BASIC, OPS, INSTS, FORWARD, WIDE, EMPTY];

fn read(text: &str) -> Result<(WordIr, Db), Vec<Diagnostic>> {
    let mut db = Db::new();
    let mut t = db.begin();
    let ir = parse(text, "t.wir", &mut t)?;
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
    for p in [
        Pred::Eq,
        Pred::Ne,
        Pred::Ult,
        Pred::Ule,
        Pred::Ugt,
        Pred::Uge,
        Pred::Slt,
        Pred::Sle,
        Pred::Sgt,
        Pred::Sge,
    ] {
        let name = super::pred_text(p);
        assert!(
            EXAMPLES
                .iter()
                .any(|t| t.contains(&format!("icmp {name} "))),
            "no example for icmp {name}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn generated_ir_round_trips(
        modules in proptest::collection::vec(proptest::collection::vec(step(), 0..40), 1..4)
    ) {
        let ir = build(&modules);
        let mut db = Db::new();
        let mut t = db.begin();
        for i in 0..3 {
            t.add_dp_region(&format!("r{i}"));
        }
        let _ = t.commit("regions");
        let first = print(&ir, &db.snapshot().design);
        let (again, db2) = read(&first).map_err(|d| TestCaseError::fail(format!("{d:?}\n{first}")))?;
        prop_assert_eq!(print(&again, &db2.snapshot().design), first);
    }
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

fn module(body: &str) -> String {
    format!("sc.word 1\nmodule \"m\" {{\n{body}}}\n")
}

#[test]
fn parse_errors_have_spans() {
    let table: Vec<(String, &str, &str)> = vec![
        (module("  %0 = input \"a\" : i8 junk\n"), "WRD0201", "junk"),
        ("sc.word 1\n?\n".into(), "WRD0201", "?"),
        (
            module("  %0 = input \"a\" : i8\n  output \"y\" %x\n"),
            "WRD0202",
            "%x",
        ),
        (
            module("  %0 = input \"a\" : i8\n  inst \"nope\" \"u\" (%0)\n"),
            "WRD0202",
            "\"nope\"",
        ),
        (module("  %0 = input \"a\" : i8 #3\n"), "WRD0202", "#3"),
        (
            module("  %a = input \"a\" : i8\n  %a = input \"b\" : i8\n"),
            "WRD0203",
            "%a",
        ),
        (
            "sc.word 1\ndp_region #0 \"a\"\ndp_region #0 \"b\"\n".into(),
            "WRD0203",
            "#0",
        ),
        ("sc.word 2\n".into(), "WRD0204", "2"),
        ("module \"m\" {\n}\n".into(), "WRD0204", "module"),
        ("sc.word\n".into(), "WRD0204", "\n"),
        (module("  %0 = const 0x100 : i8\n"), "WRD0115", "0x100"),
        (module("  %0 = input \"a\\q\" : i8\n"), "WRD0201", "\\q"),
        (module("  %0 = input \"a\\x80\" : i8\n"), "WRD0201", "\\x80"),
        (module("  %0 = input \"a : i8\n"), "WRD0201", "\""),
        (module("  %0 = frob %0 : i8\n"), "WRD0201", "frob"),
        (
            module("  %0, %1 = input \"a\" : i8\n"),
            "WRD0201",
            "%0, %1 = input \"a\"",
        ),
        (module("  %0 = input \"a\"\n"), "WRD0201", "\n"),
        (
            module("  %0 = input \"a\" : i8, i8\n"),
            "WRD0201",
            "%0 = input \"a\" : i8, i8",
        ),
        (module("  %0 = add : i8\n"), "WRD0201", ":"),
        (module("  %0 = input \"a\" : i8\n"), "WRD0000", ""),
        ("sc.word 1\nmodule \"m\" {\n".into(), "WRD0201", ""),
        (module("  %0 = const 0x : i8\n"), "WRD0201", "0x"),
        (
            module("  %0 = input \"a\" : i99999999999\n"),
            "WRD0201",
            "i99999999999",
        ),
        (module("  %0 = input \"a\" : j8\n"), "WRD0201", "j8"),
        (module("  %0 = icmp zz %0, %0 : i1\n"), "WRD0201", "zz"),
    ];
    for (text, code, want) in table {
        let mut db = Db::new();
        let mut t = db.begin();
        let r = parse(&text, "t.wir", &mut t);
        if code == "WRD0000" {
            assert!(r.is_ok(), "{text}");
            continue;
        }
        let diags = r.expect_err(&text);
        let d = &diags[0];
        assert_eq!(d.code.as_str(), code, "{text}\n{diags:#?}");
        let Location::Span { file, start, end } = &d.locations[0] else {
            panic!("no span in {d:?}");
        };
        assert_eq!(file, "t.wir");
        assert!(start <= end && *end as usize <= text.len(), "{d:?}");
        let got = &text[*start as usize..*end as usize];
        if want.is_empty() {
            assert_eq!(*start as usize, text.len(), "{text}\n{d:?}");
        } else {
            assert_eq!(got, want, "{text}\n{d:?}");
            if want == "%a" || want == "#0" {
                // A duplicate is reported at its second definition.
                let last = text.match_indices(want).last().unwrap().0;
                assert_eq!(*start as usize, last, "{text}\n{d:?}");
            }
        }
    }
}

#[test]
fn empty_text_is_wrd0204() {
    let mut db = Db::new();
    let mut t = db.begin();
    let d = parse("", "t.wir", &mut t).unwrap_err();
    assert_eq!(d[0].code.as_str(), "WRD0204");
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
    let diags = read(&text).unwrap_err();
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert_eq!(diags[0].code.as_str(), "WRD0101");
    assert!(
        diags[0].message.contains("word.add"),
        "{}",
        diags[0].message
    );
}

#[test]
fn failed_parse_creates_no_regions() {
    let mut db = Db::new();
    let mut t = db.begin();
    let r = parse("sc.word 1\ndp_region #0 \"a\"\n?\n", "t.wir", &mut t);
    assert!(r.is_err());
    assert_eq!(t.design().dp_regions.len(), 0);
    let r = parse(
        &format!(
            "sc.word 1\ndp_region #0 \"a\"\n{}",
            module("  %0 = input \"a\" : i8 #0\n")
                .split_once('\n')
                .unwrap()
                .1
        ),
        "t.wir",
        &mut t,
    );
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(t.design().dp_regions.len(), 1);
}

#[test]
fn limits_are_wrd0205() {
    let big = module("  %0 = const 0x1 : i16777217\n");
    let d = read(&big).unwrap_err();
    assert_eq!(d[0].code.as_str(), "WRD0205");
    // Eight constants of the largest width fill the budget, the ninth does not.
    let mut body = String::new();
    for i in 0..=MAX_CONST_WORDS / (1 << 19) {
        let _ = writeln!(body, "  %{i} = const 0x0 : i16777216");
    }
    let d = read(&module(&body)).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code.as_str(), "WRD0205");
    assert!(d[0].message.contains("words"), "{}", d[0].message);
    let long = " ".repeat(MAX_TEXT_BYTES + 1);
    let d = read(&long).unwrap_err();
    assert_eq!(d[0].code.as_str(), "WRD0205");
    assert!(d[0].message.contains("bytes"), "{}", d[0].message);
}

const INSERTS: &[&str] = &[
    "{", "}", "(", ")", ":", ",", "\"", "%", "#", "..", "\n", "0x", "\\", "module", "loc", "i8",
];

/// An example index and up to 8 edits.
fn mutated() -> impl Strategy<Value = Vec<u8>> {
    let edit = (0..5_u8, any::<usize>(), any::<usize>(), any::<u8>());
    (0..EXAMPLES.len(), prop::collection::vec(edit, 0..=8)).prop_map(|(i, edits)| {
        let mut b = EXAMPLES[i].as_bytes().to_vec();
        for (kind, a, c, byte) in edits {
            let pos = if b.is_empty() { 0 } else { a % b.len() };
            match kind {
                0 if !b.is_empty() => b[pos] ^= byte | 1,
                1 if !b.is_empty() => {
                    let end = (pos + c % 64).min(b.len());
                    b.drain(pos..end);
                }
                2 => b.truncate(pos),
                _ => {
                    let s = INSERTS[c % INSERTS.len()].as_bytes();
                    b.splice(pos..pos, s.iter().copied());
                }
            }
        }
        b
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn random_bytes_never_panic(d in prop::collection::vec(any::<u8>(), 0..4096)) {
        crate::fuzz::text(&d);
    }

    #[test]
    fn mutated_examples_never_panic(d in mutated()) {
        crate::fuzz::text(&d);
    }
}
