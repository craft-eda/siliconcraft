//! Diagnostic codes of the DEF reader (`DEF0001` to `DEF0019`).

use craft_api::diag::{Code, CodeInfo};

/// DEF syntax error, including an unclosed string and a missing `;` or `END`.
pub const DEF0001: Code = Code::error("DEF0001");
/// A DEF construct the reader rejects (error).
pub const DEF0002: Code = Code::error("DEF0002");
/// A DEF construct the reader ignores (note, folded per construct).
pub const DEF0003: Code = Code::note("DEF0003");
/// A DEF construct that is not in the published references (warning, folded per construct).
pub const DEF0004: Code = Code::warning("DEF0004");
/// A DEF value of the wrong type, arity or range.
pub const DEF0005: Code = Code::error("DEF0005");
/// DEF units that cannot be converted exactly to the library units.
pub const DEF0006: Code = Code::error("DEF0006");
/// A declared section count that differs from the items read (warning).
pub const DEF0007: Code = Code::warning("DEF0007");
/// A DEF construct that the declared `VERSION` does not define (warning, folded).
pub const DEF0008: Code = Code::warning("DEF0008");
/// A DEF file without a `VERSION` statement (warning).
pub const DEF0009: Code = Code::warning("DEF0009");
/// A DEF file without a `UNITS DISTANCE MICRONS` statement (error).
pub const DEF0010: Code = Code::error("DEF0010");
/// A `VERSION` that is not one of the checked versions (warning).
pub const DEF0011: Code = Code::warning("DEF0011");
/// A DEF statement, section or option given twice (error).
pub const DEF0012: Code = Code::error("DEF0012");
/// A published default that the reader uses for a missing DEF statement (note, folded).
pub const DEF0013: Code = Code::note("DEF0013");
/// An unplaced DEF 6.0 pin keeps only the size of its absolute shape (note, folded).
pub const DEF0014: Code = Code::note("DEF0014");
/// A DEF route path is neither horizontal nor vertical.
pub const DEF0015: Code = Code::error("DEF0015");
/// A DEF route path has zero length.
pub const DEF0016: Code = Code::error("DEF0016");
/// An unknown keyword in a `SCANCHAINS` entry (error).
pub const DEF0017: Code = Code::error("DEF0017");
/// A `SCANCHAINS` entry repeats the name of an earlier chain (error).
pub const DEF0018: Code = Code::error("DEF0018");
/// The special wiring of a net cannot be written to the scratch folder (error).
pub const DEF0019: Code = Code::error("DEF0019");

/// Every code of this crate, in code order.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: DEF0001,
        summary: "DEF syntax error",
        explanation: "The DEF text breaks the syntax: an unclosed string, a statement without \
                      its `;`, a section without its `END`, or a token where a statement or \
                      item must start. The location is the byte range of the problem. \
                      Severity: error.",
    },
    CodeInfo {
        code: DEF0002,
        summary: "DEF construct not supported",
        explanation: "The DEF file uses a construct of the published references that the reader \
                      cannot represent without losing connectivity or placement, such as a polygon \
                      die area, a polygon pin shape or a blockage that moves with a \
                      component. The message names the construct and its context. Rewrite the \
                      construct in a supported form. Severity: error.",
    },
    CodeInfo {
        code: DEF0003,
        summary: "DEF construct ignored",
        explanation: "The DEF file uses a construct of the published references that the reader \
                      skips because the design database does not store it, such as routes. The \
                      note says what is lost. One note per construct and context, with a count. \
                      The reader coverage page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: DEF0004,
        summary: "unknown DEF construct",
        explanation: "The DEF file uses a keyword that is in none of the supported DEF versions \
                      (5.7, 5.8 and 6.0). The reader skips it. One warning per construct and \
                      context, with a count. Check the spelling. Severity: warning.",
    },
    CodeInfo {
        code: DEF0005,
        summary: "DEF value of the wrong type, arity or range",
        explanation: "A DEF statement has a value that is not of the required type, such as a \
                      coordinate that is not an integer or does not fit 32 bits, or has too \
                      few or too many values. The message names the statement. Severity: \
                      error.",
    },
    CodeInfo {
        code: DEF0006,
        summary: "DEF units cannot be converted exactly",
        explanation: "The DEF database units per micron are not a divisor of the library database \
                      units per micron, so a DEF coordinate would not convert to a whole number of \
                      library units. Export the DEF with units that divide the library units. \
                      Severity: error.",
    },
    CodeInfo {
        code: DEF0007,
        summary: "DEF section count differs from its items",
        explanation: "A section such as `COMPONENTS 12 ;` declares a count that differs from \
                      the number of items in the section. The reader uses the items it read \
                      and never allocates from the declared count. Severity: warning.",
    },
    CodeInfo {
        code: DEF0008,
        summary: "DEF construct not defined for the declared version",
        explanation: "The DEF file declares a `VERSION` and uses a construct that this \
                      version does not define: one that a later version adds, or one that \
                      6.0 removes. The reader reads or skips the construct as usual. One \
                      warning per construct and context, with a count. Severity: warning.",
    },
    CodeInfo {
        code: DEF0009,
        summary: "DEF file without VERSION",
        explanation: "The DEF file has no `VERSION` statement. The published reference gives no \
                      default version, so the reader makes no version checks. Add `VERSION 5.8 ;` \
                      or the version the writer used. Severity: warning.",
    },
    CodeInfo {
        code: DEF0010,
        summary: "DEF file without UNITS",
        explanation: "The DEF file has no `UNITS DISTANCE MICRONS` statement. The published \
                      reference gives no default, so the reader cannot scale coordinates. Add the \
                      statement. Severity: error.",
    },
    CodeInfo {
        code: DEF0011,
        summary: "DEF version not checked",
        explanation: "The `VERSION` statement names a version other than 5.7, 5.8 and 6.0. \
                      The reader reads the file and makes no version checks. Severity: \
                      warning.",
    },
    CodeInfo {
        code: DEF0012,
        summary: "DEF statement given twice",
        explanation: "A statement, a section or an option that may appear once, such as \
                      `UNITS`, `DIEAREA`, `COMPONENTS` or a pin's `NET`, appears a second \
                      time. The message names it. Severity: error.",
    },
    CodeInfo {
        code: DEF0013,
        summary: "DEF published default used",
        explanation: "The DEF file leaves out a statement or option that has a published \
                      default, such as `DIVIDERCHAR`, `BUSBITCHARS`, the `DO` of a `ROW` or \
                      the `TYPE` of a region, and the reader uses the default. The note \
                      names the default and the page that gives it. One note per construct, \
                      with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0014,
        summary: "unplaced DEF 6.0 pin keeps only the size of its shape",
        explanation: "In DEF 6.0 the shape of a pin is absolute. A pin with no placement status has no location, so the reader stores the shape moved to the origin and keeps only its size. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0015,
        summary: "DEF route path not horizontal or vertical",
        explanation: "A path of `NETS` or `SPECIALNETS` wiring goes from one point to the next along neither axis, such as a 45-degree special wire. The database holds horizontal and vertical paths only. The message gives the point. Severity: error.",
    },
    CodeInfo {
        code: DEF0016,
        summary: "DEF route path of zero length",
        explanation: "A path has zero length, which the reference forbids (LEF/DEF 6.0, Defining Routing Points): a point repeats the point before it (after a point, a `RECT`, a `WIDTH` or a `VIRTUAL` point), a `VIRTUAL` point repeats the last point, or a path has one point and nothing else. A point after a via may repeat the via point to give an extension. The span is the point. Severity: error.",
    },
    CodeInfo {
        code: DEF0017,
        summary: "unknown keyword in a DEF scan chain",
        explanation: "An entry of `SCANCHAINS` has a keyword that is in none of the supported DEF versions, after `+` or inside the parentheses of a component. The reader cannot tell where such a group ends, so it drops the whole chain. The message names the keyword. Check the spelling. Severity: error.",
    },
    CodeInfo {
        code: DEF0018,
        summary: "DEF scan chain name used twice",
        explanation: "Two entries of `SCANCHAINS` have the same chain name. The reader keeps the first and drops the second. The message names the chain. Severity: error.",
    },
    CodeInfo {
        code: DEF0019,
        summary: "DEF wiring that the reader cannot write to the scratch folder",
        explanation: "The reader writes the special wiring of a large net to a file in the scratch folder, so that it is not all in memory, and the file cannot be written or mapped (a full disk, a folder that cannot be written). The net is dropped and the read fails. The message names the net and the cause. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn def_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("DEF"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 19);
    }
}
