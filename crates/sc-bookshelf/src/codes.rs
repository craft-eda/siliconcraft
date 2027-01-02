//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// Bookshelf syntax error.
pub const BKS0001: Code = Code::error("BKS0001");
/// A Bookshelf construct the reader rejects (error).
pub const BKS0002: Code = Code::error("BKS0002");
/// A Bookshelf construct the reader ignores (note, folded per construct).
pub const BKS0003: Code = Code::note("BKS0003");
/// A Bookshelf keyword that is not in the Limbo grammar (warning, folded per keyword).
pub const BKS0004: Code = Code::warning("BKS0004");
/// A Bookshelf value of the wrong type or range.
pub const BKS0005: Code = Code::error("BKS0005");
/// A declared Bookshelf count that differs from what the file lists (warning).
pub const BKS0006: Code = Code::warning("BKS0006");
/// A Bookshelf file kind given twice in the `.aux` file.
pub const BKS0007: Code = Code::error("BKS0007");
/// A Bookshelf node with more than 65535 net pins.
pub const BKS0110: Code = Code::error("BKS0110");
/// A node name listed twice in a Bookshelf `.nodes` file.
pub const BKS0111: Code = Code::error("BKS0111");
/// A Bookshelf design with more masters than a `u32` numbers.
pub const BKS0112: Code = Code::error("BKS0112");
/// A Bookshelf file with more errors than the reader reports.
pub const BKS0118: Code = Code::error("BKS0118");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BKS0001,
        summary: "Bookshelf syntax error",
        explanation: "A Bookshelf file breaks the line syntax: a missing or wrong header, a \
                      line with too few or too many fields, a missing `:`, a `CoreRow` that \
                      is not closed, or a byte that is not text. The location is the byte \
                      range of the problem. Severity: error.",
    },
    CodeInfo {
        code: BKS0002,
        summary: "Bookshelf construct not supported",
        explanation: "The Bookshelf input uses a construct that the reader cannot represent \
                      without losing meaning: a `.shapes` file, a `Vertical` row or a net \
                      without a name. The message names the construct. Severity: error.",
    },
    CodeInfo {
        code: BKS0003,
        summary: "Bookshelf construct ignored",
        explanation: "The Bookshelf input uses a construct that the reader skips because the \
                      design does not store it, such as net weights or the routing grid. The note \
                      says what is lost. One note per construct and file kind, with a count. The \
                      reader coverage page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: BKS0004,
        summary: "unknown Bookshelf keyword",
        explanation: "The Bookshelf input has a keyword that is not in the Limbo grammar \
                      inventory. The reader skips it. One warning per keyword and file kind, with \
                      a count. Check the spelling. Severity: warning.",
    },
    CodeInfo {
        code: BKS0005,
        summary: "Bookshelf value of the wrong type or range",
        explanation: "A Bookshelf value is not a finite number where a number is required, a \
                      count or size is negative or not an integer, or a pin direction or \
                      orientation is not one the format knows. The message names the field. \
                      Severity: error.",
    },
    CodeInfo {
        code: BKS0006,
        summary: "declared Bookshelf count differs",
        explanation: "A count in the file (`NumNodes`, `NumTerminals`, `NumNets`, `NumPins`, \
                      `NumRows` or a `NetDegree`) differs from the number of items the file \
                      lists. The reader keeps what it read. Severity: warning.",
    },
    CodeInfo {
        code: BKS0007,
        summary: "Bookshelf file kind given twice",
        explanation: "The `.aux` file lists two files of the same kind, such as two `.nodes` \
                      files. Keep one. Severity: error.",
    },
    CodeInfo {
        code: BKS0110,
        summary: "Bookshelf node with too many pins",
        explanation: "A node has more than 65535 pins on the nets, which is more than a \
                      library master can number. Severity: error.",
    },
    CodeInfo {
        code: BKS0111,
        summary: "Bookshelf node name listed twice",
        explanation: "The `.nodes` file lists the same node name twice, so a net pin cannot \
                      name one node. Severity: error.",
    },
    CodeInfo {
        code: BKS0112,
        summary: "too many Bookshelf masters",
        explanation: "The design has more than 4294967295 distinct masters, which is more \
                      than a `u32` numbers. Severity: error.",
    },
    CodeInfo {
        code: BKS0118,
        summary: "too many Bookshelf errors",
        explanation: "A Bookshelf file has more than 100 errors, so the reader stopped reading. \
                      The error has no location. Fix the errors above and read again. \
                      Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn bookshelf_reader_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("BKS"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 11);
    }
}
