//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// The input is longer than `u32::MAX` bytes, so spans cannot address it.
pub const IO0001: Code = Code::new("IO0001");
/// A file could not be read or written.
pub const IO0002: Code = Code::new("IO0002");

/// LEF syntax error, including a block opener in the wrong context.
pub const LEF0001: Code = Code::new("LEF0001");
/// A LEF construct the reader rejects (error).
pub const LEF0002: Code = Code::new("LEF0002");
/// A LEF construct the reader ignores (note, folded per construct).
pub const LEF0003: Code = Code::new("LEF0003");
/// A LEF construct that is not in the published reference (warning, folded per construct).
pub const LEF0004: Code = Code::new("LEF0004");
/// A LEF value of the wrong type or arity.
pub const LEF0005: Code = Code::new("LEF0005");
/// A LEF `UNITS` factor other than 1.
pub const LEF0006: Code = Code::new("LEF0006");

/// Liberty syntax error.
pub const LIB0001: Code = Code::new("LIB0001");
/// Liberty groups nested deeper than [`crate::MAX_DEPTH`].
pub const LIB0002: Code = Code::new("LIB0002");
/// A Liberty number that is not finite.
pub const LIB0003: Code = Code::new("LIB0003");
/// A Liberty construct the reader rejects (error).
pub const LIB0004: Code = Code::new("LIB0004");
/// A Liberty construct the reader ignores (note, folded per construct).
pub const LIB0005: Code = Code::new("LIB0005");
/// A Liberty construct that is not in the published reference (warning, folded per construct).
pub const LIB0006: Code = Code::new("LIB0006");
/// A Liberty value of the wrong type or arity.
pub const LIB0007: Code = Code::new("LIB0007");
/// A bad Liberty function expression.
pub const LIB0008: Code = Code::new("LIB0008");
/// A Liberty table whose `values` count is not the product of its local index lengths.
pub const LIB0009: Code = Code::new("LIB0009");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: IO0001,
        summary: "input longer than u32::MAX bytes",
        explanation: "Spans store byte offsets as `u32`, so a reader cannot address an input \
                      longer than `u32::MAX` bytes. Severity: error. Split the input.",
    },
    CodeInfo {
        code: IO0002,
        summary: "file could not be read or written",
        explanation: "The operating system refused to read or write a file. The message names \
                      the path and the cause. Severity: error. Check the path and the \
                      permissions.",
    },
    CodeInfo {
        code: LEF0001,
        summary: "LEF syntax error",
        explanation: "The LEF text breaks the syntax: an unclosed string, a missing `;`, a \
                      block opener in the wrong context or an `END` that does not match. The \
                      location is the byte range of the problem. Severity: error.",
    },
    CodeInfo {
        code: LEF0002,
        summary: "LEF construct not supported",
        explanation: "The LEF file uses a construct of the published reference that the \
                      reader cannot represent without losing meaning, such as a `PATH` or an \
                      iterated shape. The message names the construct and its context. \
                      Severity: error. Rewrite the shape with rectangles.",
    },
    CodeInfo {
        code: LEF0003,
        summary: "LEF construct ignored",
        explanation: "The LEF file uses a construct of the published reference that the \
                      reader skips because the compiled library does not store it. The \
                      note says what is lost. One note per construct and context, with a \
                      count. Severity: note. The reader coverage page lists every construct.",
    },
    CodeInfo {
        code: LEF0004,
        summary: "unknown LEF construct",
        explanation: "The LEF file uses a keyword that is in none of the supported LEF \
                      versions (5.7, 5.8 and 6.0). The reader skips it. One warning per \
                      construct and context, with a count. Severity: warning. Check the \
                      spelling.",
    },
    CodeInfo {
        code: LEF0005,
        summary: "LEF value of the wrong type or arity",
        explanation: "A LEF statement has a value that is not a number where a number is \
                      required, or has too few or too many values. The message names the \
                      statement. Severity: error.",
    },
    CodeInfo {
        code: LEF0006,
        summary: "LEF UNITS factor other than 1",
        explanation: "A `UNITS` statement in the LEF file gives a factor other than 1. The \
                      reader accepts only the factor 1 and takes the scale from \
                      `DATABASE MICRONS`. Severity: error.",
    },
    CodeInfo {
        code: LIB0001,
        summary: "Liberty syntax error",
        explanation: "The Liberty text breaks the syntax: an unclosed string, comment or \
                      group, or a missing `;`, `)` or `}`. The location is the byte range of \
                      the problem. Severity: error.",
    },
    CodeInfo {
        code: LIB0002,
        summary: "Liberty groups nested too deep",
        explanation: "Groups are nested deeper than the scanner accepts (`MAX_DEPTH`). \
                      Real libraries stay far below the limit. Severity: error.",
    },
    CodeInfo {
        code: LIB0003,
        summary: "Liberty number not finite",
        explanation: "A number in the Liberty file is too large for an `f64`, such as `1e999`, so \
                      it is not finite. Severity: error.",
    },
    CodeInfo {
        code: LIB0004,
        summary: "Liberty construct not supported",
        explanation: "The Liberty file uses a construct of the published reference that the \
                      reader cannot represent without losing meaning. The message names the \
                      construct and says why. Severity: error.",
    },
    CodeInfo {
        code: LIB0005,
        summary: "Liberty construct ignored",
        explanation: "The Liberty file uses a construct of the published reference that the \
                      reader skips because the compiled library does not store it. The note \
                      says what is lost. One note per construct and context, with a count. \
                      Severity: note. The reader coverage page lists every construct.",
    },
    CodeInfo {
        code: LIB0006,
        summary: "unknown Liberty construct",
        explanation: "The Liberty file uses a name that is not in the published reference \
                      inventory. The reader skips it. One warning per construct and context, \
                      with a count. Severity: warning. Check the spelling.",
    },
    CodeInfo {
        code: LIB0007,
        summary: "Liberty value of the wrong type or arity",
        explanation: "A Liberty attribute has a value of the wrong type, or a group has the \
                      wrong number of arguments. The message names the statement. Severity: \
                      error.",
    },
    CodeInfo {
        code: LIB0008,
        summary: "bad Liberty function expression",
        explanation: "A `function`, `three_state`, `clear` or similar expression cannot be \
                      parsed. The message gives the expression and the reason. Severity: \
                      error.",
    },
    CodeInfo {
        code: LIB0009,
        summary: "Liberty table values do not match its indexes",
        explanation: "The number of `values` in a table is not the product of its own index \
                      lengths. Severity: error. A table with indexes from its template is \
                      checked later, by the lib build.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn io_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("IO") || s.starts_with("LEF") || s.starts_with("LIB"));
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 17);
    }
}
