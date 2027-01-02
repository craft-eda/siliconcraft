//! Tests of the text form.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::collections::BTreeMap;

use craft_api::diag::{Diagnostic, Location};
use craft_core::id::{DpRegionId, LibCellId};
use craft_db::Db;
use craft_irtext::harness::{assert_canonical, check_spans, mutated, runner};
use proptest::prelude::*;

use super::{MAX_TEXT_BYTES, parse, print};
use crate::verify_tests::{generated, op};
use crate::{BitIr, CellKind, DffSpec, Lit, NodeKind, SetReset, verify};

use crate::fuzz::{BASIC, ESCAPES, FORWARD, SEEDS_TEXT as EXAMPLES};

fn lc(n: u32) -> LibCellId {
    LibCellId::new(n)
}

fn read(text: &str) -> Result<(BitIr, Db), Vec<Diagnostic>> {
    let mut db = Db::new();
    let mut t = db.begin();
    let ir = parse(text, "t.bit", &mut t)?;
    let _ = t.commit("parse");
    Ok((ir, db))
}

/// `print(parse(text))`.
fn round(text: &str) -> String {
    let (ir, db) = read(text).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
    print(&ir, &db.snapshot().design)
}

/// A design with the regions `mac_0`, `mac_1`, ... for the IDs 0, 1, ...
fn design(n: u32) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..n {
        t.add_dp_region(&format!("mac_{i}"));
    }
    let _ = t.commit("regions");
    db
}

/// The `BASIC` text, built with the builder in the order of the text.
fn basic_ir() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let top = ir.add_module("top");
    let other = ir.add_module("other");
    let r0 = Some(DpRegionId::new(0));
    let r1 = Some(DpRegionId::new(1));
    let x = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, x).unwrap();
    ir.set_module_scopes(top, 4).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let n4 = ir.and(top, a, b.not(), r0).unwrap();
    ir.set_node_origin(n4.node(), 2).unwrap();
    let n5 = ir.xor(top, a, b, None).unwrap();
    let spec = DffSpec {
        clk,
        d: n4,
        en: Some(b.not()),
        async_ctrl: Some((a, SetReset::Set)),
        sync_ctrl: Some((b, SetReset::Reset)),
    };
    let (_, q) = ir.dff(top, spec, "q[0]", r0).unwrap();
    ir.set_node_origin(q.node(), 3).unwrap();
    let (_, l) = ir.latch(top, clk, n5.not(), "l[0]", None).unwrap();
    ir.set_node_origin(l.node(), 1).unwrap();
    let (_, g) = ir.clock_gate(top, clk, a, b, "icg", None).unwrap();
    ir.set_node_origin(g.node(), 3).unwrap();
    let (_, fa) = ir
        .cell(top, CellKind::FullAdder, lc(0), &[a, b, clk], None)
        .unwrap();
    ir.set_node_origin(fa[0].node(), 3).unwrap();
    let (_, fx) = ir
        .fixed_cell(top, lc(2), "u_cg", &[(5, a), (1, b.not())], &[7, 3], None)
        .unwrap();
    ir.set_node_origin(fx[1].node(), 2).unwrap();
    let (i, _) = ir.inst(top, leaf, "u0", &[n4]).unwrap();
    ir.set_inst_origin(i, 1).unwrap();
    let (sink, _) = ir
        .fixed_cell(top, lc(4), "u_sink", &[(0, a)], &[], None)
        .unwrap();
    ir.set_cell_origin(sink, 3).unwrap();
    ir.add_output(top, "y", 0, q.not()).unwrap();
    ir.add_output(top, "y", 1, Lit::FALSE).unwrap();
    ir.add_tri_output(top, "t", 0, a, b, lc(1)).unwrap();
    let p = ir.add_input(other, "p", 0).unwrap();
    let q = ir.add_input(other, "q", 0).unwrap();
    let (_, outs) = ir
        .cell(other, CellKind::HalfAdder, lc(3), &[p, q], r1)
        .unwrap();
    ir.add_output(other, "s", 0, outs[0]).unwrap();
    ir.add_output(other, "c", 0, outs[1]).unwrap();
    ir
}

#[test]
fn canonical_examples_round_trip() {
    assert_canonical(EXAMPLES, round);
    assert_canonical(&[ESCAPES], round);
    // The escapes are in the text, not only in the value.
    assert!(ESCAPES.contains("\\x01") && ESCAPES.contains("\\x7f") && ESCAPES.contains("\\n"));
}

#[test]
fn the_builder_prints_the_example_and_the_example_reads_as_the_builder_made_it() {
    let ir = basic_ir();
    assert!(verify(&ir, &design(2).snapshot().design.dp_regions).is_ok());
    assert_eq!(print(&ir, &design(2).snapshot().design), BASIC);
    let (read, _) = read(BASIC).unwrap();
    assert!(
        read.content_eq(&ir),
        "the read value differs from the built one"
    );
}

#[test]
fn every_construct_has_an_example() {
    for word in [
        "input",
        "and",
        "xor",
        "dff",
        "latch",
        "clock_gate",
        "full_adder",
        "half_adder",
        "compressor_4_2",
        "fixed",
        "inst",
        "output",
        "tri",
        "clk",
        "d",
        "en",
        "async",
        "sync",
        "set",
        "reset",
        "te",
        "lib",
        "scope",
        "scopes",
    ] {
        assert!(
            EXAMPLES.iter().any(|t| t
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| w == word)),
            "no example for {word}"
        );
    }
    assert!(EXAMPLES.iter().any(|t| t.contains("~%")));
    assert!(EXAMPLES.iter().any(|t| t.contains(" #1\n")));
    assert!(EXAMPLES.iter().any(|t| t.contains("-> ()")));
    assert!(EXAMPLES.iter().any(|t| t.contains("%0")));
}

#[test]
fn literals_read_as_nodes_and_complements() {
    let (ir, _) = read(BASIC).unwrap();
    let top = ir.modules()[1];
    let nodes = ir.nodes_of(top);
    // The `and` is node 4 of the module.
    let g = nodes[3];
    assert_eq!(ir.node_kind(g), NodeKind::And);
    let [f0, f1] = ir.fanins(g);
    assert_eq!((f0.node(), f0.is_compl()), (nodes[0], false));
    assert_eq!((f1.node(), f1.is_compl()), (nodes[1], true));
    // The flop has all its controls.
    let s = ir.seq_of(nodes[5]).unwrap();
    let info = ir.seq_info(s);
    assert_eq!(info.clk, Some(Lit::new(nodes[2], false)));
    assert_eq!(info.en, Some(Lit::new(nodes[1], true)));
    assert_eq!(
        info.async_ctrl,
        Some((Lit::new(nodes[0], false), SetReset::Set))
    );
    assert_eq!(
        info.sync_ctrl,
        Some((Lit::new(nodes[1], false), SetReset::Reset))
    );
    assert_eq!(ir.str(ir.seq_name(s)), "q[0]");
}

#[test]
fn fixed_cells_keep_master_pins_and_names() {
    let (ir, _) = read(BASIC).unwrap();
    let top = ir.modules()[1];
    let cells = ir.cells_of(top);
    let fixed = cells
        .iter()
        .copied()
        .find(|c| ir.cell_kind(*c) == CellKind::Fixed && ir.cell_output_count(*c) == 2)
        .unwrap();
    assert_eq!(ir.str(ir.cell_name(fixed)), "u_cg");
    assert_eq!(ir.cell_libcell(fixed), lc(2));
    assert_eq!(ir.cell_master_pins(fixed), (vec![5, 1], vec![7, 3]));
    let sink = cells.last().copied().unwrap();
    assert_eq!(ir.str(ir.cell_name(sink)), "u_sink");
    assert_eq!(ir.cell_output_count(sink), 0);
}

#[test]
fn forward_references_resolve() {
    let (ir, _) = read(FORWARD).unwrap();
    let nodes = ir.nodes_of(ir.modules()[0]);
    let q = ir.seq_info(ir.seq_of(nodes[2]).unwrap());
    assert_eq!(q.data, Lit::new(nodes[3], false));
    assert_eq!(q.en, Some(Lit::new(nodes[4], false)));
    let g = ir.seq_info(ir.seq_of(nodes[7]).unwrap());
    assert_eq!(g.clk, Some(Lit::new(nodes[8], false)));
    assert_eq!(g.data, Lit::FALSE);
}

#[test]
fn escaped_names_round_trip() {
    let (ir, _) = read(ESCAPES).unwrap();
    assert_eq!(ir.module_name(ir.modules()[0]), "we\"ird\\");
    let names: Vec<String> = (0..ir.str_count())
        .map(|i| ir.str(crate::BStrId::new(i)).to_owned())
        .collect();
    for want in ["a\nb", "q\u{1}[0]", "u\u{7f}", "\u{e9}"] {
        assert!(names.iter().any(|n| n == want), "{want:?} in {names:?}");
    }
}

#[test]
fn printing_is_stable_and_skips_dead_rows() {
    let mut ir = basic_ir();
    let db = design(2);
    let first = print(&ir, &db.snapshot().design);
    assert_eq!(print(&ir, &db.snapshot().design), first);
    // Kill the xor (no users but the latch, so kill the latch first), the latch and the
    // sink cell: the text loses their lines and the numbers close up.
    let top = ir.modules()[1];
    let nodes = ir.nodes_of(top);
    ir.kill_node(nodes[6]).unwrap();
    ir.kill_node(nodes[4]).unwrap();
    let cells = ir.cells_of(top);
    ir.kill_cell(*cells.last().unwrap()).unwrap();
    let text = print(&ir, &db.snapshot().design);
    assert!(!text.contains("latch"), "{text}");
    assert!(!text.contains("xor"), "{text}");
    assert!(!text.contains("u_sink"), "{text}");
    assert!(text.contains("%6 = clock_gate"), "{text}");
    assert_eq!(round(&text), text);
}

#[test]
fn regions_are_numbered_densely_in_id_order() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    ir.and(m, a, Lit::TRUE, Some(DpRegionId::new(3))).unwrap();
    ir.and(m, a, Lit::TRUE, Some(DpRegionId::new(1))).unwrap();
    let db = design(4);
    let text = print(&ir, &db.snapshot().design);
    assert_eq!(
        text,
        "sc.bit 1\ndp_region #0 \"mac_1\"\ndp_region #1 \"mac_3\"\nmodule \"m\" {\n  %1 = input \"a\" 0\n  %2 = and ~%0, %1 #1\n  %3 = and ~%0, %1 #0\n}\n"
    );
    assert_eq!(round(&text), text);
}

// ---- generated circuits ----

/// Per live module: the name, the count of each node kind, cells, instances and ports.
/// The name, node kinds, cell, instance and port counts of a module.
type Census = (String, BTreeMap<u8, u32>, usize, usize, usize);

fn census(ir: &BitIr) -> Vec<Census> {
    ir.modules()
        .into_iter()
        .map(|m| {
            let mut kinds = BTreeMap::new();
            for n in ir.nodes_of(m) {
                *kinds.entry(ir.node_kind(n).code()).or_insert(0) += 1;
            }
            (
                ir.module_name(m).to_owned(),
                kinds,
                ir.cells_of(m).len(),
                ir.insts_of(m).len(),
                ir.ports_of(m).len(),
            )
        })
        .collect()
}

#[test]
fn generated_ir_round_trips() {
    let strategy = (
        proptest::collection::vec(op(), 0..30),
        proptest::collection::vec(op(), 0..40),
    );
    let mut r = runner(256, 0x0b17_7e87);
    r.run(&strategy, |(ops0, ops1)| {
        let mut ir = generated(&ops0, &ops1);
        // Spread origins over the gates of every module.
        for m in ir.modules() {
            ir.set_module_scopes(m, 3).unwrap();
            for n in ir.nodes_of(m) {
                if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                    ir.set_node_origin(n, n.raw() % 3).unwrap();
                }
            }
        }
        let db = design(4);
        let design = &db.snapshot().design;
        let first = print(&ir, design);
        let (back, db2) =
            read(&first).map_err(|d| TestCaseError::fail(format!("{d:?}\n{first}")))?;
        prop_assert_eq!(census(&back), census(&ir));
        prop_assert!(first.contains("scopes 3"));
        prop_assert_eq!(print(&back, &db2.snapshot().design), first.clone());
        let r = verify(&back, &db2.snapshot().design.dp_regions);
        prop_assert!(r.is_ok(), "{:?}", r.diags);
        Ok(())
    })
    .unwrap();
}

// ---- errors ----

fn module(body: &str) -> String {
    format!("sc.bit 1\nmodule \"m\" {{\n{body}}}\n")
}

/// Parses `text` and returns the diagnostics of its failure.
fn fails(text: &str) -> Vec<Diagnostic> {
    let mut db = Db::new();
    let mut t = db.begin();
    match parse(text, "t.bit", &mut t) {
        Ok(_) => panic!("parsed:\n{text}"),
        Err(d) => d,
    }
}

/// Checks the first diagnostic and the span of every diagnostic.
fn check(text: &str, code: &str, want: &str, msg: &str) {
    let diags = fails(text);
    for d in &diags {
        let [Location::Span { file, start, end }] = &d.locations[..] else {
            panic!("expected one span in {d:?}\n{text}");
        };
        assert_eq!(file, "t.bit");
        assert!(
            start <= end && craft_api::diag::text_index(*end) <= text.len(),
            "{d:?}"
        );
    }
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
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "one row per case")]
fn syntax_errors_have_spans() {
    let table: Vec<(String, &str, &str)> = vec![
        (
            module("  %1 = input \"a\" 0 junk\n"),
            "junk",
            "expected the end of the line",
        ),
        ("sc.bit 1\n?\n".into(), "?", "unexpected character"),
        (
            module("  %2 = input \"a\" 0\n"),
            "%2",
            "nodes are numbered in order: expected `%1`",
        ),
        (
            module("  %1 = input \"a\" 0\n  %1 = input \"b\" 0\n"),
            "%1",
            "expected `%2`",
        ),
        (module("  %a = input \"a\" 0\n"), "%a", "expected `%1`"),
        (
            module("  %1, %2 = and %0, %0\n"),
            "%1, %2 = and %0, %0",
            "this line makes 1 node, the line names 2",
        ),
        (
            module("  %1 = output \"y\" 0 %0\n"),
            "%1 = output \"y\" 0 %0",
            "this line makes 0 nodes, the line names 1",
        ),
        (
            module("  %1 = tri \"t\" 0 en %0 data %0 lib 0\n"),
            "%1 = tri \"t\" 0 en %0 data %0 lib 0",
            "this line makes 0 nodes, the line names 1",
        ),
        (
            module("  and %0, %0\n"),
            "and %0, %0",
            "this line makes 1 node, the line names 0",
        ),
        (
            module("  %1 = fixed lib 0 \"f\" () -> (1, 2)\n"),
            "%1 = fixed lib 0 \"f\" () -> (1, 2)",
            "the line names 1 nodes and 2 output pins",
        ),
        (
            module("  %1 = nand %0, %0\n"),
            "nand",
            "expected a line kind such as `and`, `dff` or `output`",
        ),
        (
            module("  bogus\n"),
            "bogus",
            "expected a line kind such as `and`, `dff` or `output`",
        ),
        (
            module("  %1 = dff \"q\" d %0 clk %0\n"),
            "d",
            "expected `clk`",
        ),
        (
            module("  %1 = dff \"q\" clk %0 d %0 async maybe %0\n"),
            "maybe",
            "expected `set` or `reset`",
        ),
        (
            module("  %1 = dff \"q\" clk %0 d %0 sync set\n"),
            "\n",
            "expected a value such as `%0`",
        ),
        (
            module("  %1 = dff \"q\" clk %0 d %0 sync set %0 en %0\n"),
            "en",
            "expected the end of the line",
        ),
        (
            module("  %1 = latch \"l\" d %0 en %0\n"),
            "d",
            "expected `en`",
        ),
        (
            module("  %1 = clock_gate \"g\" clk %0 en %0 d %0\n"),
            "d",
            "expected `te`",
        ),
        (
            module("  %1 = input ~\"a\" 0\n"),
            "~",
            "expected the port name",
        ),
        (
            module("  %1 = and ~~%0, %0\n"),
            "~",
            "expected a value such as `%0`",
        ),
        (module("  %1 = and %0 %0\n"), "%0", "expected `,`"),
        (module("  %1 = full_adder (%0)\n"), "(", "expected `lib`"),
        (
            module("  %1 = fixed lib 0 \"f\" (1 %0) (2)\n"),
            "(",
            "expected `->`",
        ),
        (
            module("  %1 = fixed lib 0 \"f\" (%0) -> ()\n"),
            "%0",
            "expected a master pin number",
        ),
        (module("  inst \"m\" \"u\" (%0\n"), "\n", "expected `)`"),
        (module("  output \"y\" %0\n"), "%0", "expected a bit number"),
        ("sc.bit 1\n\n".into(), "\n", "blank lines are not allowed"),
        (
            "sc.bit 1\nmodule \"m\" {\n\n}\n".into(),
            "\n",
            "blank lines are not allowed",
        ),
        ("sc.bit 1".into(), "", "the text must end with a newline"),
        (
            "sc.bit 1\nmodule \"m\" {\n".into(),
            "",
            "the module is not closed by `}`",
        ),
        (
            "sc.bit 1\nmodule \"m\" {\n}\ndp_region #0 \"a\"\n".into(),
            "dp_region",
            "`dp_region` lines come before the modules",
        ),
        (
            "sc.bit 1\ndp_region 0 \"a\"\n".into(),
            "0",
            "expected a region such as `#0`",
        ),
        (
            "sc.bit 1\nmodule m {\n}\n".into(),
            "m",
            "expected the module name",
        ),
        (
            "sc.bit 1\nlibrary \"m\" {\n}\n".into(),
            "library",
            "expected `dp_region` or `module`",
        ),
        (
            module("  %1 = input \"a\" 0 #1 #2\n"),
            "#2",
            "expected the end of the line",
        ),
        (
            module("  %1 = input \"a\" 0 loc \"f\" 1..2\n"),
            "loc",
            "expected the end of the line",
        ),
    ];
    for (text, want, msg) in table {
        check(&text, "BIT0601", want, msg);
    }
}

#[test]
fn canonical_spacing_is_required() {
    let table: Vec<(String, &str, &str)> = vec![
        (
            module("  %1 =  input \"a\" 0\n"),
            "input",
            "expected 1 spaces before this token, found 2",
        ),
        (
            module("  %1 = input \"a\" 0 \n"),
            "\n",
            "expected 0 spaces before this token, found 1",
        ),
        (
            module(" %1 = input \"a\" 0\n"),
            "%1",
            "expected 2 spaces before this token, found 1",
        ),
        (
            module("%1 = input \"a\" 0\n"),
            "%1",
            "expected 2 spaces before this token, found 0",
        ),
        (
            module("  %1 = input \"a\" 0\n  %2 = and %1,%1\n"),
            "%1",
            "expected 1 spaces before this token, found 0",
        ),
        (
            module("  %1 = input \"a\" 0\n  %2 = and %1 , %1\n"),
            ",",
            "expected 0 spaces before this token, found 1",
        ),
        (
            module("  %1 = input \"a\" 0\n  %2 = and %1, ~ %1\n"),
            "%1",
            "expected 0 spaces before this token, found 1",
        ),
        (
            module("  fixed lib 0 \"f\" ( ) -> ()\n"),
            ")",
            "expected 0 spaces before this token, found 1",
        ),
        (
            module("  fixed lib 0 \"f\" ()->()\n"),
            "->",
            "expected 1 spaces before this token, found 0",
        ),
        (
            "sc.bit  1\n".into(),
            "1",
            "expected 1 spaces before this token, found 2",
        ),
        (
            "sc.bit 1\n  module \"m\" {\n}\n".into(),
            "module",
            "expected 0 spaces before this token, found 2",
        ),
        ("sc.bit 1\r\n".into(), "\r", "unexpected character"),
        (
            module("  %1 = input \"a\" 00\n"),
            "00",
            "a number has no leading zeros",
        ),
        (
            module("  %1 = input \"a\" 0\n\t%2 = input \"b\" 0\n"),
            "\t",
            "unexpected character",
        ),
    ];
    for (text, want, msg) in table {
        check(&text, "BIT0601", want, msg);
    }
}

#[test]
fn names_must_be_defined() {
    let table: Vec<(String, &str, &str)> = vec![
        (
            module("  output \"y\" 0 %5\n"),
            "%5",
            "`%5` is not defined in module \"m\"",
        ),
        (
            module("  %1 = input \"a\" 0\n  output \"y\" 0 ~%2\n"),
            "%2",
            "`%2` is not defined",
        ),
        (
            module("  output \"y\" 0 %01\n"),
            "%01",
            "`%01` is not defined",
        ),
        (module("  output \"y\" 0 %x\n"), "%x", "`%x` is not defined"),
        (
            module("  output \"y\" 0 %4294967295\n"),
            "%4294967295",
            "is not defined",
        ),
        (
            module("  inst \"nope\" \"u\" ()\n"),
            "\"nope\"",
            "there is no module \"nope\"",
        ),
        (
            module("  %1 = input \"a\" 0 #3\n"),
            "#3",
            "region #3 is not declared",
        ),
        (
            module("  %1 = full_adder lib 0 (%9, %0, %0)\n"),
            "%9",
            "`%9` is not defined",
        ),
    ];
    for (text, want, msg) in table {
        check(&text, "BIT0602", want, msg);
    }
}

#[test]
fn names_must_be_unique() {
    check(
        "sc.bit 1\nmodule \"m\" {\n}\nmodule \"m\" {\n}\n",
        "BIT0603",
        "\"m\"",
        "module \"m\" is defined twice",
    );
    let text = "sc.bit 1\ndp_region #0 \"a\"\ndp_region #0 \"b\"\nmodule \"m\" {\n  %1 = input \"a\" 0 #0\n}\n";
    check(text, "BIT0603", "#0", "region #0 is declared twice");
    let d = fails(text);
    let Location::Span { start, .. } = &d[0].locations[0] else {
        unreachable!()
    };
    assert_eq!(
        craft_api::diag::text_index(*start),
        text.rfind("#0 \"b\"").unwrap()
    );
}

#[test]
fn header_is_checked() {
    for (text, want, msg) in [
        ("", "", "the text must start with `sc.bit 1`"),
        (
            "sc.word 1\n",
            "sc.word",
            "the text must start with `sc.bit 1`",
        ),
        (
            "module \"m\" {\n}\n",
            "module",
            "the text must start with `sc.bit 1`",
        ),
        ("sc.bit 2\n", "2", "the version 2 is not supported, only 1"),
        ("sc.bit\n", "\n", "the version is missing after `sc.bit`"),
        ("sc.bit x\n", "x", "the version is missing after `sc.bit`"),
    ] {
        check(text, "BIT0604", want, msg);
    }
}

#[test]
fn limits_are_bit0605_and_bit0607() {
    // The guard on the length, without a text of the size of the cap.
    assert!(super::parse::check_size(MAX_TEXT_BYTES, "t").is_ok());
    let d = super::parse::check_size(MAX_TEXT_BYTES + 1, "t").unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert!(MAX_TEXT_BYTES < u32::MAX as usize);
    assert_eq!(d[0].code().as_str(), "BIT0605");
    assert!(d[0].message.contains("bytes"), "{}", d[0].message);
    // A number that does not fit 32 bits is a lexical error, not a limit of the form.
    check(
        &module("  fixed lib 0 \"f\" (4294967296 %0) -> ()\n"),
        "BIT0601",
        "4294967296",
        "a number is too big",
    );
    check(
        &module("  fixed lib 0 \"f\" (65536 %0) -> ()\n"),
        "BIT0607",
        "65536",
        "a master pin is at most 65535",
    );
    check(
        &module("  %1 = fixed lib 0 \"f\" () -> (65536)\n"),
        "BIT0607",
        "65536",
        "a master pin is at most 65535",
    );
    // The largest pin reads.
    assert!(read(&module("  %1 = fixed lib 0 \"f\" (65535 %0) -> (65534)\n")).is_ok());
}

#[test]
fn scope_syntax_errors_have_spans() {
    check(
        &module("  %1 = input \"a\" 0 scope 0\n"),
        "BIT0601",
        "0",
        "scope 0 is not written",
    );
    check(
        "sc.bit 1\nmodule \"m\" scopes 1 {\n}\n",
        "BIT0601",
        "1",
        "has no `scopes`",
    );
    check(
        "sc.bit 1\nmodule \"m\" scopes {\n}\n",
        "BIT0601",
        "{",
        "expected a scope count",
    );
    check(
        &module("  %1 = input \"a\" 0 scope x\n"),
        "BIT0601",
        "x",
        "expected a scope number",
    );
    for line in [
        "  output \"y\" 0 %0 scope 1\n",
        "  tri \"t\" 0 en %0 data %0 lib 1 scope 1\n",
    ] {
        let text = module(line);
        let at = text.find("scope").unwrap();
        check(
            &text,
            "BIT0601",
            &text[at..at + 5],
            "expected the end of the line",
        );
    }
    check(
        &module("  %1 = input \"a\" 0 #0 scope 1\n"),
        "BIT0601",
        "scope",
        "expected the end of the line",
    );
}

#[test]
fn origins_print_and_read_back_on_every_kind_of_row() {
    let ir = basic_ir();
    let text = print(&ir, &design(2).snapshot().design);
    for want in [
        "module \"top\" scopes 4 {",
        "and %1, ~%2 scope 2 #0",
        "scope 3 #0\n",
        "latch \"l[0]\" en %3 d ~%5 scope 1\n",
        "full_adder lib 0 (%1, %2, %3) scope 3\n",
        "-> (7, 3) scope 2\n",
        "inst \"leaf\" \"u0\" (%4) scope 1\n",
        "-> () scope 3\n",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    // The module without scopes stays as it was.
    assert!(text.contains("module \"other\" {"));
}

#[test]
fn unused_region_is_bit0606() {
    check(
        "sc.bit 1\ndp_region #0 \"a\"\nmodule \"m\" {\n}\n",
        "BIT0606",
        "#0",
        "region #0 is declared and no node or cell uses it",
    );
}

#[test]
fn parse_runs_verifier() {
    let table: Vec<(String, &str, &str)> = vec![
        // The operands of an and are sorted.
        (
            module("  %1 = input \"a\" 0\n  %2 = and ~%1, %1\n"),
            "BIT0102",
            "sorted",
        ),
        // A loop through logic.
        (
            module("  %1 = and %2, %2\n  %2 = and %1, %1\n"),
            "BIT0103",
            "loop",
        ),
        // Port bits ascend.
        (
            module("  output \"y\" 1 %0\n  output \"y\" 0 %0\n"),
            "BIT0104",
            "not ascending",
        ),
        // A cell has the pins of its kind.
        (
            module("  %1, %2 = full_adder lib 0 (%0)\n"),
            "BIT0106",
            "input",
        ),
        // An instance matches its module.
        (
            "sc.bit 1\nmodule \"l\" {\n  %1 = input \"x\" 0\n}\nmodule \"m\" {\n  inst \"l\" \"u\" ()\n}\n"
                .to_owned(),
            "BIT0107",
            "input",
        ),
        // A module cannot instantiate itself.
        (
            module("  inst \"m\" \"u\" ()\n"),
            "BIT0111",
            "itself",
        ),
        // Names of sequential elements are unique.
        (
            module("  %1 = dff \"q\" clk %0 d %0\n  %2 = dff \"q\" clk %0 d %0\n"),
            "BIT0403",
            "q",
        ),
        // A fixed cell uses a master pin once.
        (
            module("  fixed lib 0 \"f\" (1 %0, 1 %0) -> ()\n"),
            "BIT0405",
            "master pin",
        ),
        // Cell outputs must be consecutive nodes.
        (
            module("  %1 = full_adder lib 0 (%0, %0, %0)\n"),
            "BIT0106",
            "output",
        ),
        // An origin is a scope of its module.
        (
            module("  %1 = input \"a\" 0 scope 1\n"),
            "BIT0115",
            "origin 1",
        ),
        (
            "sc.bit 1\nmodule \"m\" scopes 3 {\n  %1 = input \"a\" 0\n  %2 = and %1, %1 scope 3\n}\n"
                .to_owned(),
            "BIT0115",
            "origin 3",
        ),
        (
            "sc.bit 1\nmodule \"m\" scopes 0 {\n}\n".to_owned(),
            "BIT0115",
            "no scope",
        ),
        (
            "sc.bit 1\nmodule \"m\" scopes 2 {\n  %1, %2 = full_adder lib 0 (%0, %0, %0) scope 2\n}\n"
                .to_owned(),
            "BIT0115",
            "cell 0 has origin 2",
        ),
    ];
    for (text, code, msg) in table {
        let diags = fails(&text);
        let d = diags
            .iter()
            .find(|d| d.code().as_str() == code)
            .unwrap_or_else(|| panic!("no {code} in {diags:?}\n{text}"));
        assert!(d.message.contains(msg), "{msg:?} not in {:?}", d.message);
    }
}

#[test]
fn failed_parse_creates_no_regions() {
    let head = "sc.bit 1\ndp_region #0 \"a\"\n";
    let cases = [
        (format!("{head}?\n"), "BIT0601"),
        (
            format!("{head}module \"m\" {{\n  %1 = input \"a\" 0 #0\n  output \"y\" 0 %x\n}}\n"),
            "BIT0602",
        ),
        // The verifier fails and the region is declared and used.
        (
            format!("{head}module \"m\" {{\n  %1 = and %2, %2 #0\n  %2 = and %1, %1\n}}\n"),
            "BIT0103",
        ),
    ];
    for (text, code) in cases {
        let mut db = Db::new();
        let mut t = db.begin();
        let d = parse(&text, "t.bit", &mut t).unwrap_err();
        assert!(d.iter().any(|d| d.code().as_str() == code), "{code}: {d:?}");
        assert_eq!(t.design().dp_regions.len(), 0, "{code}");
    }
}

#[test]
fn regions_follow_the_existing_ones() {
    let text = "sc.bit 1\ndp_region #7 \"a\"\nmodule \"m\" {\n  %1 = input \"a\" 0\n  %2 = and %1, %1 #7\n}\n";
    let mut db = Db::new();
    let mut t = db.begin();
    t.add_dp_region("before");
    let ir = parse(text, "t.bit", &mut t).unwrap();
    assert_eq!(t.design().dp_regions.len(), 2);
    let n = ir.nodes_of(ir.modules()[0])[1];
    assert_eq!(ir.node_dp_region(n), Some(DpRegionId::new(1)));
    let r = verify(&ir, &t.design().dp_regions);
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    let _ = t.commit("parse");
    assert_eq!(print(&ir, &db.snapshot().design), text.replace("#7", "#0"));
}

#[test]
fn parse_after_dropped_region_uses_real_ids() {
    let text = "sc.bit 1\ndp_region #0 \"a\"\nmodule \"m\" {\n  %1 = input \"a\" 0 #0\n}\n";
    let mut db = Db::new();
    let mut t = db.begin();
    t.add_dp_region("x");
    drop(t);
    let mut t = db.begin();
    let ir = parse(text, "t.bit", &mut t).unwrap();
    let n = ir.nodes_of(ir.modules()[0])[0];
    let real = ir.node_dp_region(n).unwrap();
    assert_eq!(real, DpRegionId::new(1));
    let _ = t.commit("parse");
    let design = &db.snapshot().design;
    assert!(design.dp_regions.alive.get(real.raw()).to_owned());
    assert!(verify(&ir, &design.dp_regions).is_ok());
}

// ---- hostile text ----

const INSERTS: &[&str] = &[
    "{",
    "}",
    "(",
    ")",
    ",",
    "\"",
    "%",
    "#",
    "~",
    "->",
    "..",
    "\n",
    "\\",
    "module",
    "fixed",
    "inst",
    "lib",
    "%0",
    "~%0",
    "4294967295",
    "65536",
    "dff",
    "async",
    "tri",
];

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
        let mut v = b"sc.bit 1\nmodule \"m\" {\n  ".to_vec();
        v.extend(d);
        crate::fuzz::text(&v);
    }

    #[test]
    fn mutated_examples_never_panic(d in mutated_examples()) {
        crate::fuzz::text(&d);
    }
}

#[test]
fn fuzz_seeds_pass_and_parse() {
    for s in crate::fuzz::SEEDS_TEXT {
        crate::fuzz::text(s.as_bytes());
    }
    // The seeds that must read are the canonical examples.
    for s in crate::fuzz::SEEDS_TEXT {
        if EXAMPLES.contains(s) {
            assert!(read(s).is_ok(), "{s}");
        }
    }
    // Every example is a seed, so the fuzzer starts from every construct.
    for e in EXAMPLES {
        assert!(crate::fuzz::SEEDS_TEXT.contains(e));
    }
}

#[test]
fn fuzz_entry_checks_spans() {
    let d = fails("sc.bit 1\n?\n");
    check_spans(&d, "t.bit", 11, &["BIT0601"]);
}

#[test]
fn the_vector_mark_of_a_port_is_read_and_printed() {
    let (ir, _) = read(crate::fuzz::VECTORS).unwrap();
    let m = ir.modules()[0];
    let marks: Vec<(String, bool)> = ir
        .ports_of(m)
        .into_iter()
        .map(|p| {
            let i = ir.port_info(p);
            (ir.str(i.name).to_owned(), i.vector)
        })
        .collect();
    assert_eq!(
        marks,
        [
            ("a".to_owned(), true),
            ("s".to_owned(), false),
            ("o".to_owned(), true),
            ("p".to_owned(), false)
        ]
    );
    assert_eq!(round(crate::fuzz::VECTORS), crate::fuzz::VECTORS);
    // A mark on a port of two bits is the verifier's `BIT0104`.
    let bad = "sc.bit 1\nmodule \"v\" {\n  %1 = input \"a\" 0 vector\n  %2 = input \"a\" 1\n}\n";
    let d = read(bad).unwrap_err();
    assert!(
        d.iter()
            .any(|d| d.code().as_str() == "BIT0104" && d.message.contains("vector mark")),
        "{d:?}"
    );
}

/// The table of the boundary pin cells is in the text: `pin "port" bit in|out` ends a fixed cell
/// before its scope, the text reads back to the same table and prints as it was.
#[test]
fn a_boundary_pin_cell_is_in_the_text_and_reads_back() {
    let text = "sc.bit 1\n\
        module \"top\" scopes 2 {\n  \
          %1 = input \"a\" 0\n  \
          %2 = fixed lib 3 \"u/y[1]$pin\" (0 %1) -> (1) pin \"y\" 1 out scope 1\n  \
          %3 = fixed lib 3 \"u/a$pin\" (0 %2) -> (1) pin \"a\" scalar in scope 1\n  \
          output \"o\" 0 %3\n}\n";
    assert_canonical(&[text], round);
    let (ir, _) = read(text).unwrap();
    assert_eq!(ir.pin_cell_count(), 2);
    let rows: Vec<(String, u32, bool, bool, u32)> = ir
        .pin_cells()
        .map(|(_, n, p)| (ir.str(n).to_owned(), p.bit, p.scalar, p.output, p.scope))
        .collect();
    assert!(
        rows.contains(&("u/y[1]$pin".to_owned(), 1, false, true, 1)),
        "{rows:?}"
    );
    assert!(
        rows.contains(&("u/a$pin".to_owned(), 0, true, false, 1)),
        "{rows:?}"
    );
    // The direction is `in` or `out`.
    let bad = text.replace("pin \"a\" scalar in", "pin \"a\" scalar up");
    let Err(e) = read(&bad) else {
        panic!("a direction that is neither `in` nor `out` was read")
    };
    assert!(
        e.iter()
            .any(|d| d.message.contains("expected `in` or `out`")),
        "{e:?}"
    );
}
