//! Fuzz entry points for the AIGER reader.
//!
//! The entry point reads the input; on success it writes the value in both forms, reads each
//! back and checks that nothing is lost, and converts combinational circuits to a module that
//! the verifier accepts. Every span of a diagnostic is inside the input. The `fuzz/` crate
//! (cargo-fuzz) and the bounded proptest runs in the AIGER tests both call it.

use craft_api::diag::{Diagnostic, Location};
use craft_db::DpRegionTable;

use crate::aiger::{Format, aig_to_module, module_to_aig, read, write};
use crate::{BitIr, verify};

/// Small valid files that cover every construct: both forms, every section, every symbol kind.
pub const SEEDS_AIGER: &[&[u8]] = &[
    b"aag 3 2 0 1 1\n2\n4\n6\n6 2 4\n",
    b"aag 1 0 1 2 0\n2 3\n2\n3\n",
    b"aag 1 0 1 0 0 1\n2 3 2\n2\n",
    b"aag 1 0 1 0 0 0 0 1 0\n2 3\n1\n2\n",
    b"aag 7 2 1 2 4\n2\n4\n6 8\n6\n7\n8 4 10\n10 13 15\n12 2 6\n14 3 7\n",
    b"aag 7 2 0 2 3\n2\n4\n6\n12\n6 13 15\n12 2 4\n14 3 5\ni0 x\ni1 y\no0 s\no1 c\nc\nhalf adder\n",
    b"aag 5 1 1 0 3 1 1\n2\n4 10 0\n4\n3\n6 5 3\n8 4 2\n10 9 7\n",
    b"aag 3 1 1 0 1 1 1 2 1
2
4 6 1
3
2
1
1
2
4
2
6 4 2
b0 bad\nc0 inv\nj0 live\nj1 more\nf0 fair\nl0 q\ni0 a\n",
    b"aig 3 2 0 1 1\n6\n\x02\x02",
    b"aig 3 1 1 0 1 1\n6 4\n6\n\x02\x02i0 in\nl0 st\nb0 p\nc\nnote\n",
    b"aag 0 0 0 1 0\n1\n",
];

/// A text of the Bit IR that every construct of the grammar appears in at least once.
pub const BASIC: &str = r#"sc.bit 1
dp_region #0 "mac_0"
dp_region #1 "mac_1"
module "leaf" {
  %1 = input "x" 0
  output "y" 0 %1
}
module "top" scopes 4 {
  %1 = input "a" 0
  %2 = input "b" 0
  %3 = input "clk" 0
  %4 = and %1, ~%2 scope 2 #0
  %5 = xor %1, %2
  %6 = dff "q[0]" clk %3 d %4 en ~%2 async set %1 sync reset %2 scope 3 #0
  %7 = latch "l[0]" en %3 d ~%5 scope 1
  %8 = clock_gate "icg" clk %3 en %1 te %2 scope 3
  %9, %10 = full_adder lib 0 (%1, %2, %3) scope 3
  %11, %12 = fixed lib 2 "u_cg" (5 %1, 1 ~%2) -> (7, 3) scope 2
  %13 = inst "leaf" "u0" (%4) scope 1
  fixed lib 4 "u_sink" (0 %1) -> () scope 3
  output "y" 0 ~%6
  output "y" 1 %0
  tri "t" 0 en %1 data %2 lib 1
}
module "other" {
  %1 = input "p" 0
  %2 = input "q" 0
  %3, %4 = half_adder lib 3 (%1, %2) #1
  output "s" 0 %3
  output "c" 0 %4
}
"#;

pub const SEQ: &str = r#"sc.bit 1
module "seq" {
  %1 = input "clk" 0
  %2 = input "d" 0
  %3 = dff "plain" clk %1 d %2
  %4 = dff "en" clk ~%1 d %2 en %3
  %5 = dff "arst" clk %1 d %2 async reset ~%3
  %6 = dff "aset" clk %1 d %2 async set %3
  %7 = dff "srst" clk %1 d %2 sync reset %3
  %8 = dff "sset" clk %1 d %2 sync set ~%3
  %9 = dff "all" clk %1 d %2 en %3 async set %4 sync reset %5
  %10 = latch "lat" en %1 d %2
  %11 = clock_gate "cg" clk %1 en %2 te ~%3
}
"#;

pub const FORWARD: &str = r#"sc.bit 1
module "fw" {
  %1 = input "clk" 0
  %2 = input "x" 0
  %3 = dff "q" clk %1 d %4 en %5
  %4 = xor %2, %3
  %5 = and %2, %4
  %6 = latch "l" en %1 d %7
  %7 = and %4, %6
  %8 = clock_gate "g" clk %9 en %1 te %0
  %9 = and %1, %2
  output "q" 0 %3
}
"#;

pub const ZERO: &str = r#"sc.bit 1
module "sink" {
  %1 = input "a" 0
}
module "user" {
  %1 = input "a" 0
  fixed lib 7 "f" () -> ()
  inst "sink" "u" (%1)
  output "t" 0 ~%0
}
"#;

pub const EMPTY: &str = "sc.bit 1\n";

pub const EMPTY_MODULE: &str = "sc.bit 1\nmodule \"m\" {\n}\n";

pub const ESCAPES: &str = "sc.bit 1\nmodule \"we\\\"ird\\\\\" {\n  %1 = input \"a\\nb\" 0\n}\nmodule \"m\" {\n  %1 = input \"a\" 0\n  %2 = dff \"q\\x01[0]\" clk %1 d %1\n  inst \"we\\\"ird\\\\\" \"u\\x7f\" (%1)\n  output \"\u{e9}\" 0 %2\n}\n";

pub const CELLS: &str = r#"sc.bit 1
module "cells" {
  %1 = input "a" 0
  %2 = input "b" 0
  %3 = input "c" 0
  %4 = input "d" 0
  %5 = input "e" 0
  %6, %7 = full_adder lib 0 (%1, %2, %3)
  %8, %9 = half_adder lib 0 (%1, %2)
  %10, %11, %12 = compressor_4_2 lib 1 (%1, %2, %3, %4, %5)
}
"#;

/// Canonical texts that cover every construct of the text form, and texts with escapes.
/// Ports of one bit with and without the vector mark.
pub const VECTORS: &str = r#"sc.bit 1
module "v" {
  %1 = input "a" 0 vector
  %2 = input "s" 0
  output "o" 0 vector %1
  output "p" 0 %2
}
"#;

pub const SEEDS_TEXT: &[&str] = &[
    BASIC,
    VECTORS,
    CELLS,
    SEQ,
    FORWARD,
    ZERO,
    EMPTY,
    EMPTY_MODULE,
    ESCAPES,
];

fn check(diags: &[Diagnostic], len: usize) {
    assert!(!diags.is_empty(), "a failure without a diagnostic");
    for d in diags {
        assert!(!d.locations.is_empty(), "no location: {}", d.message);
        for l in &d.locations {
            match l {
                Location::Span { file, start, end } => {
                    assert_eq!(file, "fuzz");
                    assert!(start <= end, "start after end in {l:?}");
                    assert!(
                        craft_api::diag::text_index(*end) <= len,
                        "span past the end ({len}) in {l:?}"
                    );
                }
                Location::Object { .. } => panic!("a reader must not point at an object: {l:?}"),
            }
        }
    }
}

/// Reads `data` as an AIGER file and checks the round trips.
///
/// # Panics
/// Panics when a diagnostic span is out of bounds, a value does not survive writing and
/// reading, or a converted module fails the verifier.
pub fn aiger(data: &[u8]) {
    let aig = match read(data, "fuzz") {
        Ok(a) => a,
        Err(d) => return check(&d, data.len()),
    };
    let again = |bytes: Vec<u8>| match read(&bytes, "fuzz") {
        Ok(a) => a,
        Err(d) => panic!("a written file does not read: {d:?}"),
    };
    let ascii = write(&aig, Format::Ascii).unwrap_or_else(|d| panic!("{d:?}"));
    let from_ascii = again(ascii);
    assert_eq!(from_ascii, aig, "the ASCII form lost something");
    let re = aig.reencode();
    assert!(re.is_binary_order());
    let binary = write(&re, Format::Binary).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(
        again(binary).reencode(),
        re,
        "the binary form lost something"
    );

    let mut ir = BitIr::new();
    if let Ok((m, _)) = aig_to_module(&aig, &mut ir, "fuzz") {
        let report = verify(&ir, &DpRegionTable::default());
        assert!(report.is_ok(), "{:?}", report.diags);
        assert!(module_to_aig(&ir, m).is_ok());
    }
}

const TEXT_FILE: &str = "fuzz.bit";

/// The codes of the text reader; each has a span.
const TEXT_CODES: &[&str] = &[
    "BIT0601", "BIT0602", "BIT0603", "BIT0604", "BIT0605", "BIT0606", "BIT0607",
];

/// Reads `data` as text of the Bit IR.
///
/// A diagnostic that has a span must have it inside the input. A text that reads must verify,
/// print to a text that reads again, and print the same text the second time.
///
/// # Panics
/// Panics when a span lies outside the input, a value that read does not verify, or a printed
/// text does not read back to itself.
pub fn text(data: &[u8]) {
    use craft_db::Db;
    use craft_irtext::harness::check_spans;

    use crate::text::{parse, print};

    let src = String::from_utf8_lossy(data);
    let mut db = Db::new();
    let mut t = db.begin();
    match parse(&src, TEXT_FILE, &mut t) {
        Err(diags) => check_spans(&diags, TEXT_FILE, src.len(), TEXT_CODES),
        Ok(ir) => {
            let _ = t.commit("fuzz");
            let design = db.snapshot().design.clone();
            let report = verify(&ir, &design.dp_regions);
            assert!(report.is_ok(), "{:?}", report.diags);
            let first = print(&ir, &design);
            let mut db2 = Db::new();
            let mut t = db2.begin();
            let again = match parse(&first, TEXT_FILE, &mut t) {
                Ok(ir) => ir,
                Err(d) => panic!("printed text does not parse: {d:?}\n{first}"),
            };
            let _ = t.commit("fuzz");
            assert_eq!(print(&again, &db2.snapshot().design), first);
        }
    }
}

/// `ir` with node `n` moved to module `m` in the node table, rebuilt from its tables as the
/// checkpoint loader rebuilds a value. It makes values that the builders refuse (a gate that
/// reads a node of another module), for the tests of the checks that must refuse them.
///
/// # Panics
/// Panics when `n` is not a node of `ir`.
#[must_use]
#[doc(hidden)]
pub fn with_node_module(ir: &BitIr, n: crate::NodeId, m: crate::BModuleId) -> BitIr {
    let mut nodes = ir.nodes.clone();
    nodes.module.set(n.raw(), m.raw());
    BitIr::from_tables(
        ir.modules.clone(),
        nodes,
        ir.ports.clone(),
        ir.seqs.clone(),
        ir.cells.clone(),
        ir.insts.clone(),
        ir.tris.clone(),
        ir.wires.clone(),
        ir.strings.clone(),
    )
}
