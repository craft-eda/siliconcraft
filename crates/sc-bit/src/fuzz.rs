//! Fuzz entry points for the AIGER reader.
//!
//! The entry point reads the input; on success it writes the value in both forms, reads each
//! back and checks that nothing is lost, and converts combinational circuits to a module that
//! the verifier accepts. Every span of a diagnostic is inside the input. The `fuzz/` crate
//! (cargo-fuzz) and the bounded proptest runs in the AIGER tests both call it.

use sc_api::diag::{Diagnostic, Location};
use sc_db::DpRegionTable;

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

fn check(diags: &[Diagnostic], len: usize) {
    assert!(!diags.is_empty(), "a failure without a diagnostic");
    for d in diags {
        assert!(!d.locations.is_empty(), "no location: {}", d.message);
        for l in &d.locations {
            match l {
                Location::Span { file, start, end } => {
                    assert_eq!(file, "fuzz");
                    assert!(start <= end, "start after end in {l:?}");
                    assert!(*end as usize <= len, "span past the end ({len}) in {l:?}");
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
