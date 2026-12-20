//! The layout of the export: port fields and register leaves.

use sc_word::WordIr;
use sc_word::text::{Detached, parse_with};
use sc_word_lean::layout;

/// A module whose ops carry numeric first attributes (an extract offset, a wide constant) far above
/// the number of strings of the module: only the ports name a string.
const NUMERIC_ATTRS: &str = "sc.word 1\n\
     module \"lay\" {\n  %0 = input \"c\" : i1\n  %1 = input \"a\" : i64\n  \
     %2 = extract %1, 40 : i8\n  %3 = const 0xa5 : i8\n  %4 = xor %2, %3 : i8\n  \
     %5 = reg \"q[7:0]\" %0, %4 : i8\n  output \"y\" %5\n}\n";

#[test]
fn layout_reads_only_the_port_names_as_strings() {
    let (ir, _): (WordIr, _) = parse_with(NUMERIC_ATTRS, "lay.sw", &mut Detached::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let l = layout(&ir, "lay").unwrap_or_else(|d| panic!("{d:#?}"));
    let ports: Vec<_> = l
        .inputs
        .iter()
        .map(|p| (p.port.as_str(), p.width))
        .collect();
    assert_eq!(ports, [("c", 1), ("a", 64)]);
    let outs: Vec<_> = l
        .outputs
        .iter()
        .map(|p| (p.port.as_str(), p.width))
        .collect();
    assert_eq!(outs, [("y", 8)]);
    let regs: Vec<_> = l.regs.iter().map(|r| (r.name.as_str(), r.width)).collect();
    assert_eq!(regs, [("q[7:0]", 8)]);
}
