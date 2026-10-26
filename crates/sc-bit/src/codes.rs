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
/// An operand is not sorted, or another kind has a stray value.
pub const BIT0102: Code = Code::new("BIT0102");
/// A loop through logic.
pub const BIT0103: Code = Code::new("BIT0103");
/// A port is not valid.
pub const BIT0104: Code = Code::new("BIT0104");
/// A sequential row is not valid.
pub const BIT0105: Code = Code::new("BIT0105");
/// A cell does not have the pin counts of its kind.
pub const BIT0106: Code = Code::new("BIT0106");
/// An instance does not match its module.
pub const BIT0107: Code = Code::new("BIT0107");
/// A region tag is not valid.
pub const BIT0108: Code = Code::new("BIT0108");
/// Cell or instance outputs are not in place.
pub const BIT0109: Code = Code::new("BIT0109");
/// A tri-state row and its port disagree.
pub const BIT0110: Code = Code::new("BIT0110");
/// The hierarchy is recursive.
pub const BIT0111: Code = Code::new("BIT0111");
/// A module with a tri-state port is instantiated.
pub const BIT0112: Code = Code::new("BIT0112");
/// The node table is not valid.
pub const BIT0113: Code = Code::new("BIT0113");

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
        code: BIT0102,
        summary: "operands or values not valid",
        explanation: "The operands of an `and` and of an `xor` are sorted by literal; an `xor` may store complemented operands. An input and a sequential node store the second value 0. No other kind has a literal fanin. Severity: error.",
    },
    CodeInfo {
        code: BIT0103,
        summary: "loop through logic",
        explanation: "Every cycle must pass through a flop, a latch, or the enable or test enable of a clock gate. A cell reads all its inputs into all its outputs. An instance reads by the summary of its callee: an output reads the inputs it reaches through logic. Severity: error.",
    },
    CodeInfo {
        code: BIT0104,
        summary: "port not valid",
        explanation: "A port names a live module and a string of the pool. The bits of one name are unique and ascending in port order, for inputs and outputs apart. An input port is driven by the uncomplemented input node that names the port back. An output port is driven by a valid literal. Severity: error.",
    },
    CodeInfo {
        code: BIT0105,
        summary: "sequential row not valid",
        explanation: "A sequential row and its node name each other and agree on the kind. A flop has a clock and data, a latch an enable and data, a clock gate a clock, an enable and a test enable. Unused slots are absent and the flags match the controls. Severity: error.",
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
        explanation: "An instance needs a live callee module, one input per input port of the \
                      callee and one live output node per output port of the callee, and \
                      the output nodes of a dead instance are dead. A module with a live \
                      instance takes no new input or output port. Severity: error.",
    },
    CodeInfo {
        code: BIT0108,
        summary: "region tag not valid",
        explanation: "A tag on any node or cell row, live or dead, names a region of the table. A tag on a live row names a live region, and all live rows of one region are in one module. Severity: error.",
    },
    CodeInfo {
        code: BIT0109,
        summary: "cell or instance outputs not in place",
        explanation: "The output nodes of a cell or instance have consecutive IDs in pin or port order, and are in the module of their row. Severity: error.",
    },
    CodeInfo {
        code: BIT0110,
        summary: "tri-state row and port disagree",
        explanation: "Each tri-state output port names a live tri-state row of its module, and each live row is named by exactly one port. Severity: error.",
    },
    CodeInfo {
        code: BIT0111,
        summary: "recursive hierarchy",
        explanation: "A module cannot instantiate itself, directly or through other modules. Severity: error.",
    },
    CodeInfo {
        code: BIT0112,
        summary: "tri-state module instantiated",
        explanation: "A module with a tri-state output port is a top-level module and cannot be instantiated, because an instance has no tri-state output. A module with a live instance takes no tri-state port. Severity: error.",
    },
    CodeInfo {
        code: BIT0113,
        summary: "node table not valid",
        explanation: "Node 0 is the live constant 0 with fanin 0, no tag and no module. No other node is a constant. Every other live node is in a live module. Severity: error.",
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
