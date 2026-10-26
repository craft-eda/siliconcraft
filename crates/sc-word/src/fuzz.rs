//! Fuzz entry point of the Word IR text reader.
//!
//! The entry point reads bytes as text, asserts that every span of a diagnostic is inside
//! the input, and for a text that parses asserts that printing it again is stable. The
//! reader never panics otherwise. The `fuzz/` crate (cargo-fuzz) and the bounded proptest
//! runs of the text module both call it.

use sc_api::diag::Location;
use sc_db::Db;

use crate::text::{parse, print};

const FILE: &str = "fuzz.wir";

/// Parses `data` as text of the Word IR.
///
/// # Panics
/// Panics when a span lies outside the input, or when a parsed value does not print to a
/// text that parses to the same text again.
pub fn text(data: &[u8]) {
    let src = String::from_utf8_lossy(data);
    let mut db = Db::new();
    let mut t = db.begin();
    match parse(&src, FILE, &mut t) {
        Err(diags) => {
            for d in diags {
                for l in &d.locations {
                    if let Location::Span { file, start, end } = l {
                        assert_eq!(file, FILE);
                        assert!(start <= end, "start after end in {l:?}");
                        assert!(*end as usize <= src.len(), "span past the end in {l:?}");
                    }
                }
            }
        }
        Ok((ir, _)) => {
            let _ = t.commit("fuzz");
            let first = print(&ir, &db.snapshot().design);
            let mut t = db.begin();
            let again = match parse(&first, FILE, &mut t) {
                Ok((ir, _)) => ir,
                Err(d) => panic!("printed text does not parse: {d:?}\n{first}"),
            };
            let _ = t.commit("fuzz");
            assert_eq!(print(&again, &db.snapshot().design), first);
        }
    }
}
