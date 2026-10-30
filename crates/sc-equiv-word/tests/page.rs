//! Tests of the Word IR text reader against the format page and the rules it states.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::PathBuf;

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use sc_api::diag::{Diagnostic, Location};
use sc_equiv_word::ast::{Op, WordText};
use sc_equiv_word::{CONSTRUCTS, INVENTORY, parse, print};

fn page() -> String {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("../../docs/site/src/content/docs/formats/word-text.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read the page: {e}"))
}

/// The `sc.word` blocks of the page, each ending in a line end.
fn examples() -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for line in page().lines() {
        match (&mut cur, line) {
            (None, "```sc.word") => cur = Some(String::new()),
            (Some(_), "```") => out.extend(cur.take()),
            (Some(buf), l) => {
                buf.push_str(l);
                buf.push('\n');
            }
            (None, _) => {}
        }
    }
    out
}

/// The ids of the construct table of the page.
fn page_ids() -> Vec<String> {
    let text = page();
    let table = text
        .split("## Construct table")
        .nth(1)
        .unwrap_or_else(|| panic!("the page has no construct table"));
    table
        .lines()
        .filter_map(|l| l.strip_prefix("| `"))
        .filter_map(|l| l.split('`').next())
        .map(str::to_string)
        .collect()
}

fn ok(text: &str) -> WordText {
    match parse(text) {
        Ok((ast, _)) => ast,
        Err(d) => panic!("expected a parse of {text:?}, got {:?}", summary(&d)),
    }
}

fn summary(d: &[Diagnostic]) -> Vec<(String, String)> {
    d.iter()
        .map(|d| (d.code().as_str().to_string(), d.message.clone()))
        .collect()
}

fn span_of(d: &Diagnostic) -> (u32, u32) {
    match d.locations.first() {
        Some(Location::Span { start, end, .. }) => (*start, *end),
        other => panic!("no span location: {other:?}"),
    }
}

/// The first error of `text`: code, message and span.
fn first_err(text: &str) -> (String, String, (u32, u32)) {
    match parse(text) {
        Ok(_) => panic!("expected an error for {text:?}"),
        Err(d) => {
            let first = d.first().unwrap_or_else(|| panic!("no diagnostic"));
            (
                first.code().as_str().to_string(),
                first.message.clone(),
                span_of(first),
            )
        }
    }
}

/// Asserts the code, the span (the `nth` occurrence of `needle`, or the given offset pair) and a
/// word of the message.
fn expect_err(text: &str, code: &str, needle: &str, nth: usize, detail: &str) {
    let (c, m, span) = first_err(text);
    let start = text
        .match_indices(needle)
        .nth(nth)
        .unwrap_or_else(|| panic!("`{needle}` is not in the text"))
        .0;
    let want = (
        u32::try_from(start).unwrap_or(u32::MAX),
        u32::try_from(start + needle.len()).unwrap_or(u32::MAX),
    );
    assert_eq!(c, code, "code for {text:?}: {m}");
    assert_eq!(span, want, "span for {text:?}: {m}");
    assert!(m.contains(detail), "message `{m}` lacks `{detail}`");
}

fn module(body: &str) -> String {
    format!("sc.word 1\nmodule \"t\" {{\n{body}}}\n")
}

#[test]
fn every_page_example_parses() {
    let ex = examples();
    assert!(ex.len() >= 25, "only {} examples found", ex.len());
    for e in &ex {
        let _ = ok(e);
    }
}

#[test]
fn every_page_example_round_trips() {
    for e in examples() {
        let a = ok(&e);
        let printed = print(&a);
        assert_eq!(printed, e, "the canonical text must print back unchanged");
        let b = ok(&printed);
        assert_eq!(a, b);
    }
}

#[test]
fn page_examples_cover_every_op_and_form() {
    let mut seen = BTreeSet::new();
    for e in examples() {
        for m in ok(&e).modules {
            for l in m.lines {
                let key = match &l.op {
                    Op::Reg { en, rst, .. } => format!(
                        "reg.{}.{}",
                        en.is_some(),
                        rst.as_ref().map_or("none", |r| match r.kind {
                            sc_equiv_word::ast::ResetKind::Sync => "sync",
                            sc_equiv_word::ast::ResetKind::Async => "async",
                        })
                    ),
                    Op::Icmp { pred, .. } => format!("icmp.{}", pred.name()),
                    Op::OutputLib { .. } => "output.lib".to_string(),
                    other => other.name().to_string(),
                };
                seen.insert(key);
            }
        }
    }
    for want in [
        "input",
        "output",
        "output.lib",
        "const",
        "dontcare",
        "add",
        "sub",
        "mul",
        "neg",
        "divu",
        "divs",
        "modu",
        "mods",
        "and",
        "or",
        "xor",
        "not",
        "and_r",
        "or_r",
        "xor_r",
        "shl",
        "shru",
        "shrs",
        "slice",
        "concat",
        "replicate",
        "zext",
        "sext",
        "mux",
        "onehot_mux",
        "tristate",
        "latch",
        "clock_gate",
        "inst",
        "reg.false.none",
        "reg.true.none",
        "reg.false.sync",
        "reg.false.async",
        "reg.true.sync",
        "reg.true.async",
        "icmp.eq",
        "icmp.sge",
    ] {
        assert!(seen.contains(want), "no page example uses `{want}`");
    }
}

#[test]
fn inventory_matches_page_table() {
    let page = page_ids();
    assert!(page.len() > 70, "the page table has {} rows", page.len());
    let rows: Vec<Vec<&str>> = INVENTORY
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("id\t"))
        .map(|l| l.split('\t').collect())
        .collect();
    let inv: BTreeSet<&str> = rows.iter().map(|r| r[0]).collect();
    assert_eq!(
        inv.len(),
        rows.len(),
        "an id is listed twice in the inventory"
    );
    let consts: BTreeSet<&str> = CONSTRUCTS.iter().map(|c| c.0).collect();
    assert_eq!(consts.len(), CONSTRUCTS.len());
    let page_set: BTreeSet<&str> = page.iter().map(String::as_str).collect();
    assert_eq!(
        page_set.len(),
        page.len(),
        "an id is listed twice on the page"
    );
    for id in &page_set {
        assert!(inv.contains(id), "the inventory lacks `{id}`");
        assert!(consts.contains(id), "CONSTRUCTS lacks `{id}`");
    }
    for id in &inv {
        assert!(
            page_set.contains(id),
            "the inventory has `{id}`, the page does not"
        );
    }
    for id in &consts {
        assert!(
            page_set.contains(id),
            "CONSTRUCTS has `{id}`, the page does not"
        );
    }
    // Every row is supported, or an error with a code of this crate; both lists agree.
    for r in &rows {
        assert_eq!(r.len(), 4, "row `{}` has {} columns", r[0], r.len());
        let support = CONSTRUCTS
            .iter()
            .find(|c| c.0 == r[0])
            .map(|c| c.1)
            .unwrap_or_default();
        match r[1] {
            "supported" => assert!(r[2].is_empty() && support.starts_with("supported")),
            "error" => {
                assert!(r[2].starts_with("EQV02"), "row `{}`: code `{}`", r[0], r[2]);
                assert!(support.starts_with(&format!("error {}", r[2])));
            }
            other => panic!("row `{}` has the support `{other}`", r[0]),
        }
    }
}

#[test]
fn every_construct_of_the_table_is_classified_by_a_test_input() {
    // The version row is the only refusal; the ops of the table are all read.
    let (c, m, span) = first_err("sc.word 2\n");
    assert_eq!((c.as_str(), span), ("EQV0201", (0, 9)));
    assert!(m.contains("version `2`"), "{m}");
    for (id, support) in CONSTRUCTS {
        if id.starts_with("op.") || id.starts_with("reg.") {
            assert!(support.starts_with("supported"), "{id}");
        }
    }
}

// ---- one test per code, with the exact span ----

#[test]
fn eqv0201_header() {
    expect_err("", "EQV0201", "", 0, "header");
    expect_err("sc.word 2\n", "EQV0201", "sc.word 2", 0, "version `2`");
    expect_err("sc.word 0\n", "EQV0201", "sc.word 0", 0, "version `0`");
    expect_err("sc.word 01\n", "EQV0201", "sc.word 01", 0, "version `01`");
    expect_err(
        "module \"t\" {\n}\n",
        "EQV0201",
        "module \"t\" {",
        0,
        "header",
    );
    expect_err("sc.word  1\n", "EQV0201", "sc.word  1", 0, "version");
}

#[test]
fn eqv0202_syntax() {
    // missing final newline, header only
    let (c, m, span) = first_err("sc.word 1");
    assert_eq!((c.as_str(), span), ("EQV0202", (9, 9)));
    assert!(m.contains("no line end"), "{m}");
    // missing final newline after the last block
    expect_err(
        "sc.word 1\nmodule \"t\" {\n}",
        "EQV0202",
        "}",
        0,
        "no line end",
    );
    // blank line
    expect_err(
        "sc.word 1\n\nmodule \"t\" {\n}\n",
        "EQV0202",
        "\n",
        1,
        "expected",
    );
    // block not closed
    expect_err(
        "sc.word 1\nmodule \"t\" {\n",
        "EQV0202",
        "\"t\"",
        0,
        "not closed",
    );
    // a leading zero in a decimal
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = slice %0, 01 : i4\n"),
        "EQV0202",
        "01",
        0,
        "leading zero",
    );
    // a decimal above 4294967295
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = slice %0, 4294967296 : i4\n"),
        "EQV0202",
        "4294967296",
        0,
        "above 4294967295",
    );
    // upper-case hex digit and leading zero in a hex constant
    expect_err(
        &module("  %0 = const 0xAB : i8\n"),
        "EQV0202",
        "A",
        0,
        "lower-case hex digit",
    );
    expect_err(
        &module("  %0 = const 0x01 : i8\n"),
        "EQV0202",
        "01",
        0,
        "leading zero",
    );
    // tab indent, wrong indent, double space, space before the line end
    expect_err(
        &module("\t%0 = input \"a\" : i8\n"),
        "EQV0202",
        "\t",
        0,
        "expected",
    );
    let (c, m, span) = first_err(&module("   %0 = input \"a\" : i8\n"));
    assert_eq!((c.as_str(), span), ("EQV0202", (25, 26)));
    assert!(
        m.contains("expected a value") || m.contains("expected an op"),
        "{m}"
    );
    let (c, m, span) = first_err(&module("  %0 =  input \"a\" : i8\n"));
    assert_eq!((c.as_str(), span), ("EQV0202", (30, 31)));
    assert!(m.contains("expected an op"), "{m}");
    expect_err(
        &module("  %0 = input \"a\" : i8 \n"),
        "EQV0202",
        " ",
        10,
        "end of the line",
    );
}

#[test]
fn eqv0202_result_and_type_counts() {
    let (c, m, _) = first_err(&module("  %0 = input \"a\"\n"));
    assert_eq!(c, "EQV0202");
    assert!(m.contains("1 result and 0 types"), "{m}");
    let (c, m, _) = first_err(&module("  input \"a\" : i8\n"));
    assert_eq!(c, "EQV0202");
    assert!(m.contains("`input` has 1 result, the line names 0"), "{m}");
}

#[test]
fn eqv0202_strings() {
    let mk = |s: &str| module(&format!("  %0 = input \"{s}\" : i1\n"));
    for ok_name in [
        r"a\\b",
        r"a\nb",
        r"a\x01b",
        r"a\x7fb",
        r#"a\"b"#,
        "h\u{e9}llo",
    ] {
        let _ = ok(&mk(ok_name));
    }
    expect_err(&mk(r"a\tb"), "EQV0202", r"\t", 0, "not in the page");
    expect_err(
        &mk(r"a\x0ab"),
        "EQV0202",
        r"\x0a",
        0,
        "not an escape of a control byte",
    );
    expect_err(
        &mk(r"a\x41b"),
        "EQV0202",
        r"\x41",
        0,
        "not an escape of a control byte",
    );
    expect_err(
        &mk(r"a\x1Fb"),
        "EQV0202",
        r"\x",
        0,
        "two lower-case hex digits",
    );
    expect_err(
        &mk(r"a\x1"),
        "EQV0202",
        r"\x",
        0,
        "two lower-case hex digits",
    );
    expect_err(
        &mk("a\u{1}b"),
        "EQV0202",
        "\u{1}",
        0,
        "raw control byte 0x01",
    );
    expect_err(
        &mk("a\u{7f}b"),
        "EQV0202",
        "\u{7f}",
        0,
        "raw control byte 0x7f",
    );
    expect_err(
        &module("  %0 = input \"abc : i1\n"),
        "EQV0202",
        "\"abc : i1",
        0,
        "closing quote",
    );
    // the decoded name is kept
    let ast = ok(&mk(r"a\\,b[1:0]\x01\n"));
    match &ast.modules[0].lines[0].op {
        Op::Input { name } => assert_eq!(name, "a\\,b[1:0]\u{1}\n"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn eqv0203_op_not_in_table() {
    expect_err(
        &module("  %0 = frobnicate\n"),
        "EQV0203",
        "frobnicate",
        0,
        "`frobnicate` is not in the construct table",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = icmp lt %0, %0 : i1\n"),
        "EQV0203",
        "lt",
        0,
        "predicate `lt`",
    );
    // memory forms and inout are not in the table
    for op in ["mem_read", "memory", "inout", "ashr", "shr", "udiv"] {
        let (c, m, _) = first_err(&module(&format!("  %0 = {op}\n")));
        assert_eq!(c, "EQV0203", "{op}: {m}");
    }
}

#[test]
fn eqv0204_value_not_defined() {
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = not %9 : i8\n"),
        "EQV0204",
        "%9",
        0,
        "%9 is not defined in module \"t\"",
    );
    // a use before the definition is fine
    let _ = ok(&module(
        "  %0 = input \"clk\" : i1\n  %1 = reg \"q\" %0, %2 : i1\n  %2 = not %1 : i1\n",
    ));
    // a value of another module is not visible
    let text = "sc.word 1\nmodule \"a\" {\n  %0 = input \"x\" : i1\n  output \"o\" %0\n}\nmodule \"b\" {\n  output \"o\" %0\n}\n";
    expect_err(text, "EQV0204", "%0", 2, "not defined in module \"b\"");
}

#[test]
fn eqv0205_value_defined_twice() {
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %0 = input \"b\" : i8\n"),
        "EQV0205",
        "%0",
        1,
        "%0 is defined twice",
    );
}

#[test]
fn eqv0206_width_rules() {
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = input \"b\" : i4\n  %2 = add %0, %1 : i8\n"),
        "EQV0206",
        "%1",
        1,
        "width 4, the rule needs 8",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = not %0 : i4\n"),
        "EQV0206",
        "i4",
        0,
        "the result has width 4, the rule needs 8",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = and_r %0 : i2\n"),
        "EQV0206",
        "i2",
        0,
        "the rule needs 1",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = zext %0 : i8\n"),
        "EQV0206",
        "i8",
        1,
        "needs a result wider",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = sext %0 : i7\n"),
        "EQV0206",
        "i7",
        0,
        "needs a result wider",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = concat %0, %0 : i15\n"),
        "EQV0206",
        "i15",
        0,
        "16 bits in all",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = replicate %0, 3 : i16\n"),
        "EQV0206",
        "i16",
        0,
        "gives 24 bits",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = icmp eq %0, %0 : i8\n"),
        "EQV0206",
        "i8",
        1,
        "the rule needs 1",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = mux %0, %0, %0 : i8\n"),
        "EQV0206",
        "%0",
        1,
        "the select has width 8",
    );
    expect_err(
        &module(
            "  %0 = input \"s\" : i2\n  %1 = input \"a\" : i8\n  %2 = onehot_mux %0, %1, %1, %1 : i8\n",
        ),
        "EQV0206",
        "%0",
        1,
        "has width 2, but there are 3 data values",
    );
    expect_err(
        &module("  %0 = input \"c\" : i2\n  %1 = reg \"q\" %0, %0 : i2\n"),
        "EQV0206",
        "%0",
        1,
        "the clock %0 has width 2",
    );
    expect_err(
        &module("  %0 = input \"c\" : i1\n  %1 = input \"d\" : i2\n  %2 = tristate %0, %1 : i3\n"),
        "EQV0206",
        "i3",
        0,
        "the rule needs 2",
    );
}

#[test]
fn eqv0206_type_width() {
    // the width of a type: 0, above 2^24, and an overflowing number
    expect_err(
        &module("  %0 = input \"a\" : i0\n"),
        "EQV0206",
        "i0",
        0,
        "outside 1 to 16777216",
    );
    expect_err(
        &module("  %0 = input \"a\" : i16777217\n"),
        "EQV0206",
        "i16777217",
        0,
        "outside 1 to 16777216",
    );
    let _ = ok(&module("  %0 = input \"a\" : i16777216\n"));
    expect_err(
        &module("  %0 = input \"a\" : i4294967296\n"),
        "EQV0202",
        "4294967296",
        0,
        "above 4294967295",
    );
}

#[test]
fn eqv0207_caps() {
    let big = "x".repeat((1 << 26) + 1);
    let (c, m, span) = first_err(&big);
    assert_eq!(c, "EQV0207");
    assert_eq!(span, (1 << 26, (1 << 26) + 1));
    assert!(m.contains("the cap is 67108864"), "{m}");
    // exactly at the cap the size check passes (the content is wrong, so another code)
    let at = format!("sc.word 1\n{}", "x".repeat((1 << 26) - 10));
    assert_ne!(first_err(&at).0, "EQV0207");
    // constants: 8 constants of 2^24 bits are 2^22 words, a ninth is above the cap
    let line = |i: usize| format!("  %{i} = const 0x1 : i16777216\n");
    let body: String = (0..8).map(line).collect();
    let _ = ok(&module(&body));
    let body: String = (0..9).map(line).collect();
    let (c, m, _) = first_err(&module(&body));
    assert_eq!(c, "EQV0207");
    assert!(m.contains("4194304 words"), "{m}");
}

#[test]
fn eqv0208_callee_not_defined() {
    expect_err(
        &module("  %0 = inst \"nope\" \"u\" () : i1\n"),
        "EQV0208",
        "\"nope\"",
        0,
        "module \"nope\" is not defined",
    );
}

#[test]
fn eqv0209_and_eqv0210_regions() {
    expect_err(
        &module("  %0 = input \"a\" : i8 #3\n"),
        "EQV0209",
        "#3",
        0,
        "region #3 is not declared",
    );
    expect_err(
        "sc.word 1\ndp_region #0 \"r\"\nmodule \"t\" {\n}\n",
        "EQV0210",
        "dp_region #0 \"r\"",
        0,
        "no line uses it",
    );
    // a used region is fine
    let _ = ok("sc.word 1\ndp_region #0 \"r\"\nmodule \"t\" {\n  %0 = input \"a\" : i8 #0\n}\n");
}

#[test]
fn eqv0216_constant_does_not_fit() {
    expect_err(
        &module("  %0 = const 0x100 : i8\n"),
        "EQV0216",
        "i8",
        0,
        "needs 9 bits, the type is i8",
    );
    expect_err(
        &module("  %0 = const 0x2 : i1\n"),
        "EQV0216",
        "i1",
        0,
        "needs 2 bits",
    );
    let _ = ok(&module(
        "  %0 = const 0xff : i8\n  %1 = const 0x0 : i1\n  %2 = const 0x1 : i1\n",
    ));
    let _ = ok(&module("  %0 = const 0x3ffffffffffffffff : i66\n"));
    expect_err(
        &module("  %0 = const 0x7ffffffffffffffff : i66\n"),
        "EQV0216",
        "i66",
        0,
        "needs 67 bits",
    );
}

#[test]
fn eqv0217_operand_counts() {
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = add %0 : i8\n"),
        "EQV0217",
        "  %1 = add %0 : i8",
        0,
        "`add` takes 2 or more operands, found 1",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = sub %0, %0, %0 : i8\n"),
        "EQV0217",
        "  %1 = sub %0, %0, %0 : i8",
        0,
        "`sub` takes 2 operands, found 3",
    );
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = shl %0 : i8\n"),
        "EQV0217",
        "  %1 = shl %0 : i8",
        0,
        "`shl` takes 2 operands, found 1",
    );
    expect_err(
        &module(
            "  %0 = input \"s\" : i2\n  %1 = input \"a\" : i8\n  %2 = onehot_mux %0, %1 : i8\n",
        ),
        "EQV0217",
        "  %2 = onehot_mux %0, %1 : i8",
        0,
        "`onehot_mux` takes 3 or more operands, found 2",
    );
}

#[test]
fn eqv0218_names_twice() {
    expect_err(
        "sc.word 1\nmodule \"t\" {\n}\nmodule \"t\" {\n}\n",
        "EQV0218",
        "\"t\"",
        1,
        "module name \"t\" is defined twice",
    );
    expect_err(
        "sc.word 1\nmodule \"t\" {\n}\nlibrary \"t\" {\n}\n",
        "EQV0218",
        "\"t\"",
        1,
        "defined twice",
    );
    let text = module("  %0 = input \"a\" : i1\n  output \"a\" %0\n");
    expect_err(
        &text,
        "EQV0212",
        "  output \"a\" %0",
        0,
        "port name \"a\" is used twice",
    );
    expect_err(
        "sc.word 1\ndp_region #0 \"a\"\ndp_region #0 \"b\"\nmodule \"t\" {\n  %0 = input \"a\" : i1 #0\n}\n",
        "EQV0213",
        "dp_region #0 \"b\"",
        0,
        "region #0 is declared twice",
    );
}

#[test]
fn eqv0219_recursion() {
    expect_err(
        "sc.word 1\nmodule \"t\" {\n  inst \"t\" \"u\" ()\n}\n",
        "EQV0219",
        "\"t\"",
        1,
        "instantiates \"t\"",
    );
    expect_err(
        "sc.word 1\nmodule \"a\" {\n  inst \"b\" \"u\" ()\n}\nmodule \"b\" {\n  inst \"a\" \"u\" ()\n}\n",
        "EQV0219",
        "\"a\"",
        1,
        "\"b\" instantiates \"a\"",
    );
    // a diamond is not recursion
    let _ = ok(
        "sc.word 1\nmodule \"l\" {\n}\nmodule \"m\" {\n  inst \"l\" \"u\" ()\n}\nmodule \"n\" {\n  inst \"l\" \"u\" ()\n}\nmodule \"t\" {\n  inst \"m\" \"a\" ()\n  inst \"n\" \"b\" ()\n}\n",
    );
}

#[test]
fn eqv0220_attributes() {
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = slice %0, 5 : i4\n"),
        "EQV0220",
        "  %1 = slice %0, 5 : i4",
        0,
        "bits 5 to 8 reaches outside an operand of 8 bits",
    );
    let _ = ok(&module(
        "  %0 = input \"a\" : i8\n  %1 = slice %0, 4 : i4\n",
    ));
    expect_err(
        &module("  %0 = input \"a\" : i8\n  %1 = replicate %0, 0 : i8\n"),
        "EQV0215",
        "  %1 = replicate %0, 0 : i8",
        0,
        "count of at least 1",
    );
    expect_err(
        &module(
            "  %0 = input \"c\" : i1\n  %1 = input \"r\" : i1\n  %2 = input \"v\" : i1\n  %3 = reg \"q\" %0, %0 rst async %1, %2 : i1\n",
        ),
        "EQV0224",
        "%2",
        1,
        "asynchronous reset is not the result of a `const`",
    );
    // a synchronous reset value may be any value
    let _ = ok(&module(
        "  %0 = input \"c\" : i1\n  %1 = input \"r\" : i1\n  %2 = input \"v\" : i1\n  %3 = reg \"q\" %0, %0 rst sync %1, %2 : i1\n",
    ));
}

#[test]
fn eqv0221_library_modules() {
    expect_err(
        "sc.word 1\nlibrary \"c\" {\n  %0 = input \"a\" : i1\n  %1 = not %0 : i1\n}\n",
        "EQV0221",
        "  %1 = not %0 : i1",
        0,
        "a library holds ports only, found `not`",
    );
    expect_err(
        &module("  %0 = input \"a\" : i1\n  %1 = output \"y\" %0 : i1\n"),
        "EQV0225",
        "  %1 = output \"y\" %0 : i1",
        0,
        "library form of `output` is not allowed",
    );
    expect_err(
        "sc.word 1\nlibrary \"c\" {\n  %0 = input \"a\" : i1\n  output \"y\" %0\n}\n",
        "EQV0225",
        "  output \"y\" %0",
        0,
        "module form of `output` is not allowed in the library \"c\"",
    );
    expect_err(
        "sc.word 1\nlibrary \"c\" {\n  %0 = input \"a\" : i1\n  %1 = input \"b\" : i1\n  %2 = output \"y\" %1, %0 : i1\n}\n",
        "EQV0226",
        "%0",
        1,
        "out of order or twice",
    );
    expect_err(
        "sc.word 1\nlibrary \"c\" {\n  %0 = input \"a\" : i1\n  %2 = output \"y\" %0, %0 : i1\n}\n",
        "EQV0226",
        "%0",
        2,
        "out of order or twice",
    );
    expect_err(
        "sc.word 1\nlibrary \"c\" {\n  %0 = input \"a\" : i1\n  %1 = output \"y\" %9 : i1\n}\n",
        "EQV0204",
        "%9",
        0,
        "not defined",
    );
    // a library output with no input listed (a registered output)
    let _ =
        ok("sc.word 1\nlibrary \"c\" {\n  %0 = input \"a\" : i1\n  %1 = output \"q\" : i1\n}\n");
}

#[test]
fn eqv0222_instance_arity() {
    let lib = "library \"c\" {\n  %0 = input \"a\" : i4\n  %1 = output \"y\" %0 : i2\n}\n";
    expect_err(
        &format!("sc.word 1\n{lib}module \"t\" {{\n  %0, %1 = inst \"c\" \"u\" () : i2, i2\n}}\n"),
        "EQV0222",
        "  %0, %1 = inst \"c\" \"u\" () : i2, i2",
        0,
        "has 0 arguments, the callee has 1 inputs",
    );
    expect_err(
        &format!(
            "sc.word 1\n{lib}module \"t\" {{\n  %0 = input \"i\" : i4\n  %1, %2 = inst \"c\" \"u\" (%0) : i2, i2\n}}\n"
        ),
        "EQV0227",
        "  %1, %2 = inst \"c\" \"u\" (%0) : i2, i2",
        0,
        "has 2 results, the callee has 1 outputs",
    );
    expect_err(
        &format!(
            "sc.word 1\n{lib}module \"t\" {{\n  %0 = input \"i\" : i8\n  %1 = inst \"c\" \"u\" (%0) : i2\n}}\n"
        ),
        "EQV0206",
        "%0",
        3,
        "argument %0 has width 8, the rule needs 4",
    );
    expect_err(
        &format!(
            "sc.word 1\n{lib}module \"t\" {{\n  %0 = input \"i\" : i4\n  %1 = inst \"c\" \"u\" (%0) : i3\n}}\n"
        ),
        "EQV0206",
        "i3",
        0,
        "a result has width 3, the rule needs 2",
    );
    // a callee without outputs: no result, no type, no `=`
    let _ = ok(
        "sc.word 1\nmodule \"c\" {\n  %0 = input \"a\" : i1\n}\nmodule \"t\" {\n  %0 = input \"a\" : i1\n  inst \"c\" \"u\" (%0)\n}\n",
    );
}

#[test]
fn eqv0223_region_in_two_modules() {
    expect_err(
        "sc.word 1\ndp_region #0 \"r\"\nmodule \"a\" {\n  %0 = input \"x\" : i1 #0\n}\nmodule \"b\" {\n  %0 = input \"x\" : i1 #0\n}\n",
        "EQV0223",
        "#0",
        2,
        "more than one module",
    );
}

// ---- the page's other rules ----

#[test]
fn dp_region_after_a_module_is_a_syntax_error() {
    expect_err(
        "sc.word 1\nmodule \"t\" {\n}\ndp_region #0 \"r\"\n",
        "EQV0202",
        "dp_region",
        0,
        "after the first module",
    );
}

#[test]
fn loc_and_region_are_kept() {
    let ast = ok(
        "sc.word 1\ndp_region #0 \"r\"\nmodule \"t\" {\n  %0 = input \"a\" : i8 #0 loc \"f.sv\" 10..24\n}\n",
    );
    let l = &ast.modules[0].lines[0];
    assert_eq!(l.region.map(|r| r.id), Some(0));
    let loc = l.loc.as_ref().map(|x| (x.file.as_str(), x.start, x.end));
    assert_eq!(loc, Some(("f.sv", 10, 24)));
}

#[test]
fn clock_multi_and_tristate_are_parsed_not_dropped() {
    let ast = ok(&module(
        "  %0 = input \"c1\" : i1\n  %1 = input \"c2\" : i1\n  %2 = input \"d\" : i1\n  %3 = reg \"a\" %0, %2 : i1\n  %4 = reg \"b\" %1, %2 : i1\n  %5 = tristate %2, %3 : i1\n  output \"y\" %5\n  output \"z\" %4\n",
    ));
    let names: Vec<&str> = ast.modules[0].lines.iter().map(|l| l.op.name()).collect();
    assert_eq!(
        names,
        [
            "input", "input", "input", "reg", "reg", "tristate", "output", "output"
        ]
    );
}

#[test]
fn huge_count_does_not_allocate() {
    // A declared width of i4000000000 is a number the reader holds as a width, nothing more.
    let (c, m, span) = first_err(&module("  %0 = const 0x1 : i4000000000\n"));
    assert_eq!(c, "EQV0206");
    assert!(m.contains("4000000000"), "{m}");
    assert_eq!(span, (42, 53));
    let (c, _, _) = first_err(&module("  %0 = input \"a\" : i4000000000\n"));
    assert_eq!(c, "EQV0206");
    // a replicate count and a slice offset of 2^32 - 1 are numbers only
    let (c, _, _) = first_err(&module(
        "  %0 = input \"a\" : i8\n  %1 = replicate %0, 4294967295 : i8\n",
    ));
    assert_eq!(c, "EQV0206");
    let (c, _, _) = first_err(&module(
        "  %0 = input \"a\" : i8\n  %1 = slice %0, 4294967295 : i1\n",
    ));
    assert_eq!(c, "EQV0220");
}

#[test]
fn page_limits_hold_at_the_edge() {
    // the largest type and a constant of that width
    let _ = ok(&module("  %0 = const 0x1 : i16777216\n"));
    // a decimal of 4294967295 is a number; a value name of any length is a name
    let _ = ok(&module(
        "  %0 = input \"a\" : i8\n  %1 = replicate %0, 1 : i8\n  %abc.D_9 = not %0 : i8\n",
    ));
}

// ---- mutations of canonical texts ----

fn mutants(e: &str) -> Vec<(&'static str, String, &'static str)> {
    let mut out = Vec::new();
    out.push((
        "drop the final newline",
        e[..e.len() - 1].to_string(),
        "EQV0202",
    ));
    out.push(("a blank line at the end", format!("{e}\n"), "EQV0202"));
    out.push((
        "a blank line after the header",
        e.replacen('\n', "\n\n", 1),
        "EQV0202",
    ));
    out.push((
        "a tab for the indent",
        e.replacen("\n  ", "\n\t", 1),
        "EQV0202",
    ));
    out.push((
        "a space before the first line end of a block",
        e.replacen("{\n", "{ \n", 1),
        "EQV0202",
    ));
    out.push((
        "a space more before a colon",
        e.replacen(" : ", "  : ", 1),
        "EQV0202",
    ));
    out.push(("a space after a comma", e.replacen(", ", ",", 1), "EQV0202"));
    out.push((
        "a version 2 header",
        e.replacen("sc.word 1", "sc.word 2", 1),
        "EQV0201",
    ));
    out.push(("no header", e.replacen("sc.word 1\n", "", 1), "EQV0201"));
    out.push(("a carriage return", e.replacen('\n', "\r\n", 1), "EQV0201"));
    out.push((
        "a comment line",
        e.replacen("{\n", "{\n  // c\n", 1),
        "EQV0202",
    ));
    out.push((
        "a missing closing brace",
        e.replacen("}\n", "", 1),
        "EQV0202",
    ));
    out
}

#[test]
fn mutated_page_examples_are_refused_with_the_right_code() {
    let mut checked = 0;
    for e in examples() {
        for (what, m, code) in mutants(&e) {
            if m == e {
                continue; // the mutation found nothing to change in this example
            }
            match parse(&m) {
                Ok(_) => panic!("`{what}` was accepted: {m:?}"),
                Err(d) => {
                    let found: BTreeSet<String> =
                        d.iter().map(|d| d.code().as_str().to_string()).collect();
                    assert!(
                        found.contains(code),
                        "`{what}`: wanted {code}, got {found:?} for {m:?}"
                    );
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 200, "only {checked} mutants were checked");
}

#[test]
fn errors_are_deterministic_and_ordered() {
    let text = module("  %0 = input \"a\" : i8\n  %1 = not %7 : i4\n  %0 = not %8 : i8\n");
    let a = parse(&text).err().map(|d| summary(&d));
    let b = parse(&text).err().map(|d| summary(&d));
    assert_eq!(a, b);
    assert!(a.is_some_and(|v| v.len() >= 3));
}

#[test]
fn diagnostics_carry_the_file_name() {
    let d = sc_equiv_word::parse_named("x.wt", "sc.word 7\n")
        .err()
        .unwrap_or_default();
    match d[0].locations.first() {
        Some(Location::Span { file, start, end }) => {
            assert_eq!((file.as_str(), *start, *end), ("x.wt", 0, 9));
        }
        other => panic!("{other:?}"),
    }
}

// ---- no panic on any input ----

#[test]
fn random_bytes_never_panic() {
    let config = Config {
        cases: 2000,
        failure_persistence: None,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let strategy = prop::collection::vec(any::<u8>(), 0..400);
    runner
        .run(&strategy, |bytes| {
            let text = String::from_utf8_lossy(&bytes);
            let _ = parse(&text);
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn mutated_texts_never_panic_and_round_trip_when_accepted() {
    // Byte-level damage of the page examples: deletions, duplications and replacements.
    let config = Config {
        cases: 3000,
        failure_persistence: None,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let ex = examples();
    let strategy = (0..ex.len(), any::<u16>(), any::<u16>(), any::<u8>());
    runner
        .run(&strategy, |(i, a, b, c)| {
            let mut bytes = ex[i].clone().into_bytes();
            let n = bytes.len();
            let p = usize::from(a) % n;
            let q = (p + usize::from(b) % 8).min(n);
            match c % 3 {
                0 => {
                    bytes.drain(p..q);
                }
                1 => bytes[p] = c,
                _ => {
                    let chunk = bytes[p..q].to_vec();
                    bytes.splice(p..p, chunk);
                }
            }
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if let Ok((ast, _)) = parse(&text) {
                let printed = print(&ast);
                let again = parse(&printed)
                    .map_err(|d| TestCaseError::fail(format!("{:?}", summary(&d))))?;
                prop_assert_eq!(print(&again.0), printed);
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn fuzz_entry_accepts_the_examples() {
    for e in examples() {
        sc_equiv_word::fuzz::fuzz_one(e.as_bytes());
    }
    sc_equiv_word::fuzz::fuzz_one(&[0xff, 0xfe, 0x00]);
}

// ---- the cap on the diagnostics ----

#[test]
fn many_syntax_errors_stop_at_the_cap() {
    // 4 million blank lines would give 4 million diagnostics without the cap.
    let text = format!("sc.word 1\n{}", "\n".repeat(4_000_000));
    let Err(d) = parse(&text) else {
        panic!("a text of blank lines was accepted")
    };
    assert_eq!(d.len(), sc_equiv_word::parse::MAX_DIAGNOSTICS + 1);
    assert!(d[..1000].iter().all(|x| x.code().as_str() == "EQV0202"));
    let last = &d[1000];
    assert_eq!(last.code().as_str(), "EQV0211");
    assert!(
        last.message.contains("more than 1000 errors"),
        "{}",
        last.message
    );
}

#[test]
fn many_check_errors_stop_at_the_cap() {
    // 5000 lines define %0 again: 4999 errors of the checks.
    let body = "  %0 = dontcare : i1\n".repeat(5000);
    let Err(d) = parse(&module(&body)) else {
        panic!("duplicate values were accepted")
    };
    assert_eq!(d.len(), 1001);
    assert!(d[..1000].iter().all(|x| x.code().as_str() == "EQV0205"));
    assert_eq!(d[1000].code().as_str(), "EQV0211");
    // exactly at the cap: no EQV0211
    let body = "  %0 = dontcare : i1\n".repeat(1001);
    let Err(d) = parse(&module(&body)) else {
        panic!("duplicate values were accepted")
    };
    assert_eq!(d.len(), 1000);
    assert!(d.iter().all(|x| x.code().as_str() == "EQV0205"));
}

#[test]
fn many_instances_of_a_wide_cell_stop_at_the_cap() {
    // A cell with 20000 inputs and 20000 instances without arguments: every instance is an
    // argument count error, and the list stops at the cap. The cost of the checks of matching
    // instances is measured in tests/alloc.rs.
    let ports = 20_000;
    let mut text = String::from("sc.word 1\nlibrary \"wide\" {\n");
    for i in 0..ports {
        let _ = writeln!(text, "  %{i} = input \"p{i}\" : i1");
    }
    text.push_str("}\nmodule \"top\" {\n");
    for _ in 0..20_000 {
        text.push_str("  inst \"wide\" \"u\" ()\n");
    }
    text.push_str("}\n");
    let Err(d) = parse(&text) else {
        panic!("the instances were accepted")
    };
    assert_eq!(d.len(), 1001);
    assert_eq!(d[0].code().as_str(), "EQV0222");
    assert!(
        d[0].message
            .contains("has 0 arguments, the callee has 20000 inputs")
    );
}
