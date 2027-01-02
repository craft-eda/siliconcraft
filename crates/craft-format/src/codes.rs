//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// The input is longer than `u32::MAX` bytes, so spans cannot address it.
pub const IO0001: Code = Code::error("IO0001");
/// A file could not be read or written.
pub const IO0002: Code = Code::error("IO0002");
/// A reader coverage tally past its cap of distinct constructs (warning, once per file).
pub const IO0003: Code = Code::warning("IO0003");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: IO0001,
        summary: "input longer than u32::MAX bytes",
        explanation: "The reader of this format keeps byte offsets and counts of its input as \
                      `u32`, so it cannot address an input longer than `u32::MAX` bytes. Split \
                      the input. The DEF reader has no such limit. Severity: error.",
    },
    CodeInfo {
        code: IO0002,
        summary: "file could not be read or written",
        explanation: "The operating system refused to read or write a file. The message names the \
                      path and the cause. Check the path and the permissions. Severity: error.",
    },
    CodeInfo {
        code: IO0003,
        summary: "reader coverage tally full",
        explanation: "A reader lists each distinct ignored or unknown construct once, with a \
                      count, up to a fixed cap per file. Constructs past the cap are not \
                      listed; this one warning counts their occurrences and keeps the \
                      location of the first. Remove the unknown constructs the earlier \
                      diagnostics name. Severity: warning.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn format_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("IO"));
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 3);
    }
}
