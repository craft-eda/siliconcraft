//! The `fuzz_one` entry point of the Word IR text reader.

use crate::{parse, print};

/// Reads `data` as a Word IR text. It must never panic. A text that parses must print to a text
/// that parses, and printing the new tree again must give the same text.
///
/// # Panics
///
/// Panics if the reader breaks the round trip, which is a bug of the reader.
pub fn fuzz_one(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    if let Ok((ast, _)) = parse(&text) {
        let printed = print(&ast);
        let again = parse(&printed);
        assert!(
            again.is_ok(),
            "the printed text does not parse: {printed:?}"
        );
        if let Ok((tree, _)) = again {
            assert_eq!(print(&tree), printed, "the round trip changed the text");
        }
    }
}
