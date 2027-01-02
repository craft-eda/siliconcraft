//! `text::parse_with` reads the same IR and gives the same diagnostics as `parse`, whatever the
//! sink of the regions is, and changes the sink only when the verifier finds no error.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use std::fmt::Write as _;

use craft_db::Db;
use craft_word::text::{Detached, RegionSink, parse_with};
use craft_word::{WordIr, parse};

/// Everything the IR holds that a parse decides, as text.
fn summary(ir: &WordIr) -> String {
    let mut out = String::new();
    for m in ir.modules() {
        writeln!(out, "module {} lib={}", ir.module_name(m), ir.is_library(m)).unwrap();
        for op in ir.ops_of(m) {
            let args: Vec<u32> = ir.op_args(op).iter().map(|v| v.raw()).collect();
            let widths: Vec<u32> = ir
                .op_results(op)
                .map(|r| ir.value_width(craft_word::ValueId::new(r)))
                .collect();
            let dp = ir.op_dp_region(op).map(craft_core::id::DpRegionId::raw);
            let span = ir.op_span(op).map(|s| (s.file.to_owned(), s.start, s.end));
            writeln!(
                out,
                "{:?} attr={:?} args={args:?} res={:?} w={widths:?} dp={dp:?} span={span:?}",
                ir.op_kind(op),
                ir.op_attr(op),
                ir.op_results(op),
            )
            .unwrap();
        }
    }
    out
}

const WITH_REGIONS: &str = "sc.word 1\ndp_region #0 \"mac\"\ndp_region #1 \"alu\"\n\
    module \"top\" {\n  %0 = input \"a\" : i8\n  %1 = input \"b\" : i8\n  \
    %2 = add %0, %1 : i8 #0\n  %3 = sub %0, %1 : i8 #1 loc \"top.sv\" 10..24\n  \
    output \"s\" %2\n  output \"d\" %3\n}\n";

#[test]
fn a_detached_sink_gives_the_same_ir_and_diagnostics() {
    for text in [
        WITH_REGIONS,
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  output \"y\" %0\n}\n",
    ] {
        let mut db = Db::new();
        let mut txn = db.begin();
        let (a, da) = parse(text, "t", &mut txn).unwrap();
        let (b, db_) = parse_with(text, "t", &mut Detached::default()).unwrap();
        assert_eq!(summary(&a), summary(&b));
        assert_eq!(da, db_);
    }
}

#[test]
fn errors_are_the_same_and_leave_the_sink_alone() {
    // A syntax error, an unused region (WRD0207) and a verifier error (a bad operand width).
    let bad_width = WITH_REGIONS.replace("%1 = input \"b\" : i8", "%1 = input \"b\" : i4");
    let unused = WITH_REGIONS
        .replace(" #0\n", "\n")
        .replace(" #1 loc", " loc");
    for text in [
        "sc.word 2\n".to_owned(),
        unused,
        bad_width,
        WITH_REGIONS.replace("module", "modul"),
    ] {
        let mut db = Db::new();
        let mut txn = db.begin();
        let a = parse(&text, "t", &mut txn).unwrap_err();
        let mut sink = Detached::default();
        let b = parse_with(&text, "t", &mut sink).unwrap_err();
        assert_eq!(a, b, "{text}");
        assert_eq!(sink.table().len(), 0);
        assert_eq!(txn.design().dp_regions.len(), 0);
    }
}

#[test]
fn the_sink_gets_the_regions_in_order() {
    let mut sink = Detached::default();
    parse_with(WITH_REGIONS, "t", &mut sink).unwrap();
    assert_eq!(sink.table().len(), 2);
    let ids = sink.create(&["x"]);
    assert_eq!(ids[0].raw(), 2);
}
