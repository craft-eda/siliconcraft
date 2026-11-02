//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// The AIGER header is not valid.
pub const BIT0201: Code = Code::error("BIT0201");
/// A count exceeds the input.
pub const BIT0202: Code = Code::error("BIT0202");
/// A literal is not valid.
pub const BIT0203: Code = Code::error("BIT0203");
/// A variable is defined twice.
pub const BIT0204: Code = Code::error("BIT0204");
/// A literal is used but not defined.
pub const BIT0205: Code = Code::error("BIT0205");
/// A combinational cycle among ANDs.
pub const BIT0206: Code = Code::error("BIT0206");
/// A latch reset is not valid.
pub const BIT0207: Code = Code::error("BIT0207");
/// A binary AND encoding is not valid.
pub const BIT0208: Code = Code::error("BIT0208");
/// A symbol is not valid.
pub const BIT0209: Code = Code::error("BIT0209");
/// The input ends early.
pub const BIT0210: Code = Code::error("BIT0210");
/// A name is not UTF-8.
pub const BIT0211: Code = Code::error("BIT0211");
/// A line is not in the required form.
pub const BIT0212: Code = Code::error("BIT0212");
/// Implicit inputs are above the reader limit.
pub const BIT0213: Code = Code::error("BIT0213");
/// The input is too large to address.
pub const BIT0214: Code = Code::error("BIT0214");
/// The AIG is not in binary order.
pub const BIT0301: Code = Code::error("BIT0301");
/// A symbol cannot be written.
pub const BIT0304: Code = Code::error("BIT0304");
/// The comment cannot be written.
pub const BIT0305: Code = Code::error("BIT0305");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BIT0201,
        summary: "header not valid",
        explanation: "The first line is not `aag` or `aig` followed by 5 to 9 numbers in decimal form, single spaces and a line feed, or `M` is above (2^32 - 2) / 2 so that the literal `2M + 1` would not fit 32 bits, or the file has the binary form and `M` is not `I + L + A`. Severity: error.",
    },
    CodeInfo {
        code: BIT0202,
        summary: "count exceeds the input",
        explanation: "The header declares more inputs, latches, outputs, properties or gates than the bytes after it can hold, so the reader stops before it allocates by the count. Severity: error.",
    },
    CodeInfo {
        code: BIT0203,
        summary: "literal not valid",
        explanation: "A literal is above 2M + 1, or an input, latch or AND definition is odd or 0. Severity: error.",
    },
    CodeInfo {
        code: BIT0204,
        summary: "variable defined twice",
        explanation: "An input, a latch output and an AND output each define one variable, and no variable is defined by two of them. Severity: error.",
    },
    CodeInfo {
        code: BIT0205,
        summary: "literal used but not defined",
        explanation: "An output, next state, property, fairness or AND operand literal names a variable that no input, latch or AND defines. The constants 0 and 1 need no definition. Severity: error.",
    },
    CodeInfo {
        code: BIT0206,
        summary: "combinational cycle",
        explanation: "An AND depends on its own output through other ANDs. The check follows ANDs only, and a latch cuts the dependency. Severity: error.",
    },
    CodeInfo {
        code: BIT0207,
        summary: "latch reset not valid",
        explanation: "The optional third field of an ASCII latch line, or the second field of a binary one, is `0`, `1` or the literal of the latch itself, which means uninitialised. Severity: error.",
    },
    CodeInfo {
        code: BIT0208,
        summary: "binary AND encoding not valid",
        explanation: "A delta is not a canonical 7-bit varint of at most 5 bytes that fits 32 bits, `delta0` is 0, or a delta takes an operand below 0. Severity: error.",
    },
    CodeInfo {
        code: BIT0209,
        summary: "symbol not valid",
        explanation: "A symbol line is not `[ilobcjf]<pos> <name>` with a position below the number of items of that kind, an empty name, or a second symbol for the same kind and position. Severity: error.",
    },
    CodeInfo {
        code: BIT0210,
        summary: "input ends early",
        explanation: "The input ends inside a line, a section or a binary delta. Severity: error.",
    },
    CodeInfo {
        code: BIT0211,
        summary: "name is not UTF-8",
        explanation: "The name of a symbol holds bytes that are not UTF-8. Severity: error.",
    },
    CodeInfo {
        code: BIT0212,
        summary: "line form not valid",
        explanation: "A line holds a carriage return at its end, an empty or repeated space, a leading zero, a character that is not a digit, or the wrong number of fields for its section. Severity: error.",
    },
    CodeInfo {
        code: BIT0213,
        summary: "implicit inputs above the reader limit",
        explanation: "The binary form lists no input, so the reader holds one entry per declared input without reading a byte for it. It accepts at most 8 per byte of the file plus 1024, to bound its memory. A file above the limit may be valid. Severity: error.",
    },
    CodeInfo {
        code: BIT0214,
        summary: "input too large to address",
        explanation: "A span holds 32-bit byte offsets, so the reader refuses an input of more than 2^32 - 1 bytes. Severity: error.",
    },
    CodeInfo {
        code: BIT0301,
        summary: "AIG not in binary order",
        explanation: "The binary form lists no input and no latch literals and no left side of an AND, so the numbering must be inputs, then latches, then ANDs in order, with `lhs > rhs0 >= rhs1`. Call `reencode` first. Severity: error.",
    },
    CodeInfo {
        code: BIT0304,
        summary: "symbol cannot be written",
        explanation: "A symbol cannot be written when its name is empty or has a line feed or a carriage return, when its position is not below the count of its kind, or when another symbol has the same kind and position, because the file cannot hold it. Severity: error.",
    },
    CodeInfo {
        code: BIT0305,
        summary: "comment cannot be written",
        explanation: "A non-empty comment section must end with a line feed, as the reader requires, so the writer refuses a comment that does not and never writes a file the reader would reject. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn aiger_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("BIT"));
            assert!(seen.insert(c.code.as_str().to_owned()));
            assert_ne!(c.summary, "");
            assert_eq!(c.explanation.matches("Severity: ").count(), 1);
            assert!(
                c.explanation.trim_end().ends_with("Severity: error."),
                "{}: {}",
                c.code.as_str(),
                c.explanation
            );
        }
    }
}
