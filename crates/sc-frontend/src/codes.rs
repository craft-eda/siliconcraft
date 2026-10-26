//! The diagnostic codes of this crate.
//!
//! Ranges: `RTL00xx` RTL sources, `RTL01xx` the exchange, `RTL02xx` lowering, `RTL03xx`
//! constructs, `RTL04xx` slang diagnostics.

use sc_api::diag::{Code, CodeInfo};

/// The exchange is not valid JSON of the schema.
pub const EXCHANGE_INVALID: Code = Code::new("RTL0101");
/// The exchange format or version is not supported.
pub const EXCHANGE_VERSION: Code = Code::new("RTL0102");
/// The exchange is not in canonical form.
pub const EXCHANGE_NOT_CANONICAL: Code = Code::new("RTL0103");
/// An index of the exchange is out of range.
pub const INDEX_RANGE: Code = Code::new("RTL0104");
/// An index of the exchange does not point backwards.
pub const INDEX_FORWARD: Code = Code::new("RTL0105");
/// A width or constant rule of the exchange is violated.
pub const WIDTH_RULE: Code = Code::new("RTL0106");
/// The exchange is too large.
pub const EXCHANGE_TOO_LARGE: Code = Code::new("RTL0107");
/// A module of the exchange is not reachable from a top module.
pub const MODULE_UNREACHABLE: Code = Code::new("RTL0109");
/// The slang worker failed.
pub const SLANG_FAILED: Code = Code::new("RTL0110");
/// An error reported by slang.
pub const SLANG_ERROR: Code = Code::new("RTL0401");
/// A warning reported by slang.
pub const SLANG_WARNING: Code = Code::new("RTL0402");
/// A note reported by slang.
pub const SLANG_NOTE: Code = Code::new("RTL0403");

/// Every code of this crate, each with a summary and an explanation that ends with its
/// severity.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EXCHANGE_INVALID,
        summary: "exchange is not valid JSON of the schema",
        explanation: "The bytes of the slang exchange are not JSON, are cut short, or do not \
                      match the exchange schema (a missing, unknown or mistyped field). The \
                      message gives the line and column and the reason. The worker and this \
                      program disagree on the format, or the file is damaged. Rebuild the \
                      worker from the pinned source. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_VERSION,
        summary: "exchange format or version not supported",
        explanation: "The `format` or `version` member of the slang exchange is not the one \
                      this program reads. The message names both values. Use a worker built \
                      for this program. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_NOT_CANONICAL,
        summary: "exchange is not canonical",
        explanation: "The slang exchange is valid JSON of the schema, but its bytes differ \
                      from the canonical form (no whitespace, members in schema order, \
                      integers without sign or padding, the string escapes of the format \
                      page). The message gives the offset of the first byte that differs. \
                      Only canonical bytes are accepted, so equal designs give equal bytes. \
                      Severity: error.",
    },
    CodeInfo {
        code: INDEX_RANGE,
        summary: "exchange index out of range",
        explanation: "An index in the slang exchange (a type, module, variable, expression, \
                      statement, subroutine, construct record or file) points past the end \
                      of its table. The message names the table, the index and the table \
                      size. Severity: error.",
    },
    CodeInfo {
        code: INDEX_FORWARD,
        summary: "exchange index does not point backwards",
        explanation: "An operand or child index in the slang exchange is not below the index \
                      of the node that uses it, an instance names a module that is not \
                      earlier in the module list, or an array element or field type is not \
                      earlier in the type list. Tables are in dependency order, so this \
                      cannot be a valid design. The message names the table and both \
                      indices. Severity: error.",
    },
    CodeInfo {
        code: WIDTH_RULE,
        summary: "exchange width or constant rule violated",
        explanation: "A type width is outside 1 to the largest Word IR width, the operand and \
                      result widths of an expression do not follow the rule of its operator, \
                      or a constant is not lower-case hex without leading zeros, does not \
                      fit its width, or has overlapping x and z masks or value bits under \
                      them. The message names the module, the expression or type and the \
                      widths. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_TOO_LARGE,
        summary: "exchange too large",
        explanation: "The slang exchange is larger than the limit (the largest offset a \
                      span can hold). The message gives the size and the limit. Severity: \
                      error.",
    },
    CodeInfo {
        code: MODULE_UNREACHABLE,
        summary: "exchange module not reachable from a top module",
        explanation: "A module in the slang exchange is neither a top module nor \
                      instantiated, directly or through other modules, by one. The worker \
                      sends only the elaborated hierarchy, so this is a worker bug. The \
                      message names the module. Severity: error.",
    },
    CodeInfo {
        code: SLANG_FAILED,
        summary: "slang worker failed",
        explanation: "The slang worker ended with a non-zero exit code, or with exit code 0 \
                      and no exchange file. The message gives the exit code and the end of \
                      the standard error text. Severity: error.",
    },
    CodeInfo {
        code: SLANG_ERROR,
        summary: "slang error",
        explanation: "slang reported an error while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Fix the source. Severity: error.",
    },
    CodeInfo {
        code: SLANG_WARNING,
        summary: "slang warning",
        explanation: "slang reported a warning while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Severity: warning.",
    },
    CodeInfo {
        code: SLANG_NOTE,
        summary: "slang note",
        explanation: "slang reported a note while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_the_rtl_prefix_and_end_with_severity() {
        // An empty table would pass the loop below without checking anything.
        assert!(!CODES.is_empty());
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid() && s.starts_with("RTL"), "{s}");
            assert!(seen.insert(s), "duplicate {s}");
            assert!(!c.summary.is_empty(), "{s}");
            assert!(
                ["error", "warning", "note"]
                    .iter()
                    .any(|v| c.explanation.ends_with(&format!("Severity: {v}."))),
                "{s}"
            );
        }
    }

    #[test]
    fn exchange_codes_are_registered_with_their_severity() {
        let want = [
            (EXCHANGE_INVALID, "error"),
            (EXCHANGE_VERSION, "error"),
            (EXCHANGE_NOT_CANONICAL, "error"),
            (INDEX_RANGE, "error"),
            (INDEX_FORWARD, "error"),
            (WIDTH_RULE, "error"),
            (EXCHANGE_TOO_LARGE, "error"),
            (MODULE_UNREACHABLE, "error"),
            (SLANG_FAILED, "error"),
            (SLANG_ERROR, "error"),
            (SLANG_WARNING, "warning"),
            (SLANG_NOTE, "note"),
        ];
        for (code, sev) in want {
            let info = CODES
                .iter()
                .find(|c| c.code == code)
                .unwrap_or_else(|| panic!("{} is not registered", code.as_str()));
            assert!(
                info.explanation.ends_with(&format!("Severity: {sev}.")),
                "{}",
                code.as_str()
            );
        }
    }
}
