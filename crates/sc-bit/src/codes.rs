//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A node still has users.
pub const BIT0001: Code = Code::new("BIT0001");
/// The node limit is reached.
pub const BIT0002: Code = Code::new("BIT0002");
/// Node 0, the constant, cannot be removed.
pub const BIT0003: Code = Code::new("BIT0003");
/// A fanin is not valid.
pub const BIT0101: Code = Code::new("BIT0101");
/// A cell does not have the pin counts of its kind.
pub const BIT0106: Code = Code::new("BIT0106");
/// An instance does not match its module.
pub const BIT0107: Code = Code::new("BIT0107");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BIT0001,
        summary: "node still has users",
        explanation: "A node cannot be removed while a live node, sequential element, cell, \
                      instance, output port or tri-state port node reads it. Replace its uses \
                      first. Severity: error.",
    },
    CodeInfo {
        code: BIT0002,
        summary: "node limit reached",
        explanation: "A Bit IR holds at most 2^31 - 1 nodes, so that a literal never equals \
                      the absent value. Split the design into modules. Severity: error.",
    },
    CodeInfo {
        code: BIT0003,
        summary: "constant node cannot be removed",
        explanation: "Node 0 is the constant 0 and every module may use it. Severity: error.",
    },
    CodeInfo {
        code: BIT0101,
        summary: "fanin not valid",
        explanation: "A literal names a node that does not exist, is dead, or belongs to \
                      another module. Only node 0 may be used in any module. Severity: error.",
    },
    CodeInfo {
        code: BIT0106,
        summary: "cell shape not valid",
        explanation: "A cell node needs the input and output pin counts of its kind: 3 inputs \
                      and 2 outputs for a full adder, 2 and 2 for a half adder, 5 and 3 for a \
                      4:2 compressor. Severity: error.",
    },
    CodeInfo {
        code: BIT0107,
        summary: "instance does not match its module",
        explanation: "An instance needs a live callee module other than its own module, and \
                      one input per input port of the callee. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn bit_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("BIT"));
            assert!(seen.insert(c.code.as_str().to_owned()));
            assert_ne!(c.summary, "");
            assert!(c.explanation.contains("Severity: "));
            assert!(c.explanation.trim_end().ends_with("Severity: error."));
        }
    }
}
