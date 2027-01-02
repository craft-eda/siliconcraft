//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// A FLUTE lookup table file is missing data or malformed.
pub const LUT_DATA: Code = Code::error("STN0001");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[CodeInfo {
    code: LUT_DATA,
    summary: "FLUTE lookup table data missing or malformed",
    explanation: "A FLUTE lookup table file (`POWV9.dat` or `POST9.dat`) ends early, lacks a \
                  section or holds a value the format does not allow. The message names the \
                  file, the line and the byte offset of the first fault. The files come from \
                  `crates/sc-steiner/data/flute`; the test `embedded_tables_are_unchanged` pins \
                  them, so report the message if that test passes. Severity: error.",
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_end_with_severity() {
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(name.starts_with("STN"), "{name}");
            assert!(c.explanation.ends_with("Severity: error."), "{name}");
        }
        assert_eq!(CODES.len(), 1);
    }
}
