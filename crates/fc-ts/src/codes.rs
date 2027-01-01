//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A literal names a node that does not exist.
pub const FCT0001: Code = Code::error("FCT0001");
/// An AIGER literal is not a valid definition.
pub const FCT0002: Code = Code::error("FCT0002");
/// A literal is used but not defined.
pub const FCT0003: Code = Code::error("FCT0003");
/// A combinational cycle among ANDs.
pub const FCT0004: Code = Code::error("FCT0004");
/// An initial literal is not valid.
pub const FCT0005: Code = Code::error("FCT0005");
/// Outputs are read as bad-state properties.
pub const FCT0006: Code = Code::note("FCT0006");
/// The system is too large to address.
pub const FCT0007: Code = Code::error("FCT0007");
/// A symbol names nothing.
pub const FCT0008: Code = Code::error("FCT0008");
/// The system cannot be written as AIGER.
pub const FCT0009: Code = Code::error("FCT0009");
/// A property index is out of range.
pub const FCT0010: Code = Code::error("FCT0010");
/// A name is given to an item that does not exist.
pub const FCT0011: Code = Code::error("FCT0011");
/// Outputs are dropped.
pub const FCT0012: Code = Code::note("FCT0012");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: FCT0001,
        summary: "literal names no node",
        explanation: "A literal of the builder (an AND operand, a next-state literal, a property, an assumption or a justice item) names a node that was not declared. Severity: error.",
    },
    CodeInfo {
        code: FCT0002,
        summary: "definition not valid",
        explanation: "An input, latch or AND of the AIGER model is defined by an odd literal, by 0, by a variable above `max_var`, or a variable is defined twice. Severity: error.",
    },
    CodeInfo {
        code: FCT0003,
        summary: "literal used but not defined",
        explanation: "A literal of the AIGER model names a variable that no input, latch or AND defines. The constants 0 and 1 need no definition. Severity: error.",
    },
    CodeInfo {
        code: FCT0004,
        summary: "combinational cycle",
        explanation: "An AND depends on its own output through other ANDs. A latch cuts the dependency. Severity: error.",
    },
    CodeInfo {
        code: FCT0005,
        summary: "initial literal not valid",
        explanation: "The initial value of a register is a literal whose cone holds an input or a register that has an initial literal itself, or the literal is not a node of the system. The literal is evaluated over the initial values of the other registers. Severity: error.",
    },
    CodeInfo {
        code: FCT0006,
        summary: "outputs read as bad states",
        explanation: "The model has outputs and no bad-state and no justice property, so its outputs are the bad-state properties: in the older form of the format a bad state was listed as an output (AIGER 1.9 and Beyond, section 2). Severity: note.",
    },
    CodeInfo {
        code: FCT0007,
        summary: "system too large",
        explanation: "The inputs, latches and gates do not fit the 2^30 nodes that a system may have. Severity: error.",
    },
    CodeInfo {
        code: FCT0008,
        summary: "symbol names nothing",
        explanation: "A symbol of the AIGER model has a position that is not below the count of its kind. Severity: error.",
    },
    CodeInfo {
        code: FCT0009,
        summary: "system not writable as AIGER",
        explanation: "A register has an initial literal, which AIGER 1.9 cannot hold: its reset is 0, 1 or uninitialised. Severity: error.",
    },
    CodeInfo {
        code: FCT0010,
        summary: "property index out of range",
        explanation: "A cone names a safety or justice property that the system does not have. Severity: error.",
    },
    CodeInfo {
        code: FCT0011,
        summary: "name names no item",
        explanation: "A name is set for an input, register, assumption, property or fairness literal whose index is not below the count of its kind. Severity: error.",
    },
    CodeInfo {
        code: FCT0012,
        summary: "outputs dropped",
        explanation: "The model has outputs and also bad-state or justice properties. Outputs are not properties then, and the system has none of them. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;
    use sc_api::diag::Severity;

    #[test]
    fn fct_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("FCT"));
            assert!(seen.insert(c.code.as_str().to_owned()));
            assert_eq!(c.explanation.matches("Severity: ").count(), 1);
            let word = match c.severity() {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Note => "note",
            };
            let sev = format!("Severity: {word}.");
            assert!(
                c.explanation.trim_end().ends_with(&sev),
                "{}",
                c.code.as_str()
            );
        }
    }
}
