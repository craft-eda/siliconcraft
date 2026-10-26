//! The diagnostic codes of this crate.
//!
//! `WRD00xx` are builder codes. The verifier (`WRD01xx`) and the text form (`WRD02xx`) add
//! theirs next to these.

use sc_api::diag::{Code, CodeInfo};

/// An op still has users.
pub const WRD0001: Code = Code::new("WRD0001");
/// An op kind does not fit the form of the op spec.
pub const WRD0002: Code = Code::new("WRD0002");
/// The golden copy cannot be edited.
pub const WRD0003: Code = Code::new("WRD0003");
/// A width rule is violated.
pub const WRD0101: Code = Code::new("WRD0101");
/// An op has the wrong number of operands.
pub const WRD0102: Code = Code::new("WRD0102");
/// A reference to a missing or dead object.
pub const WRD0103: Code = Code::new("WRD0103");
/// An instance does not match its module.
pub const WRD0106: Code = Code::new("WRD0106");
/// An attribute is not valid.
pub const WRD0109: Code = Code::new("WRD0109");
/// A constant does not fit its width.
pub const WRD0115: Code = Code::new("WRD0115");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: WRD0001,
        summary: "op still has users",
        explanation: "An op cannot be killed while a live op reads one of its results. The \
                      message names the op and the user. Redirect the users first, or kill \
                      them. Severity: error.",
    },
    CodeInfo {
        code: WRD0002,
        summary: "op kind does not fit the op spec",
        explanation: "The op spec names an op kind that its form does not build, such as an \
                      n-ary spec with the kind `word.mux`. Use the spec form that belongs to the kind. \
                      Severity: error.",
    },
    CodeInfo {
        code: WRD0003,
        summary: "the golden copy cannot be edited",
        explanation: "A Word IR with the role golden is a frozen copy, kept to check later \
                      results against. A builder or edit call on it changed nothing. Edit \
                      the working value instead. Severity: error.",
    },
    CodeInfo {
        code: WRD0101,
        summary: "width rule violated",
        explanation: "The widths of the operands or the result break the rule of the op, or a \
                      width is zero or above the maximum. The message names the rule. \
                      Severity: error.",
    },
    CodeInfo {
        code: WRD0102,
        summary: "wrong number of operands",
        explanation: "The op has fewer or more operands than its kind takes. The message \
                      gives the count that the kind takes. Severity: error.",
    },
    CodeInfo {
        code: WRD0103,
        summary: "reference to a missing or dead object",
        explanation: "An operand, an operand position, a module or an op that the call names \
                      does not exist, was killed, or (for an operand) belongs to another \
                      module. The message names it. Severity: error.",
    },
    CodeInfo {
        code: WRD0106,
        summary: "instance does not match its module",
        explanation: "An instance has another number of arguments than the callee has inputs, \
                      or an argument has another width than the input. The message names the \
                      instance and the port. Severity: error.",
    },
    CodeInfo {
        code: WRD0109,
        summary: "attribute not valid",
        explanation: "An attribute of an op is not valid for its kind: a slice outside its \
                      operand, a replicate count of zero, reset flags that name an \
                      asynchronous reset without a reset or set a bit above bit 2, or an \
                      asynchronous reset value that is not the result of a `word.const` op. \
                      Severity: error.",
    },
    CodeInfo {
        code: WRD0115,
        summary: "constant does not fit its width",
        explanation: "A constant has a bit set above its width. The message gives the value \
                      and the width. Widen the constant or reduce the value. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_valid_and_documented() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(seen.insert(c.code.as_str().to_owned()));
            assert!(
                c.explanation.ends_with("Severity: error."),
                "{}",
                c.code.as_str()
            );
        }
        assert_eq!(seen.len(), 9);
    }
}
