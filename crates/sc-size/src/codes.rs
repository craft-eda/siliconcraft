//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// An input pin has no transition limit.
pub const NO_TRANSITION_LIMIT: Code = Code::error("SIZ0003");

/// The cells of a group do not have the same arcs and tables, or the slew domain is empty.
pub const GROUP_MISMATCH: Code = Code::error("SIZ0004");

/// The network has a timing loop.
pub const TIMING_LOOP: Code = Code::error("SIZ0005");

/// A group has no reference pin, or an arc has no output slew table.
pub const NO_REFERENCE: Code = Code::error("SIZ0006");

/// The library gives no area, no positive capacitance or no cell for a group.
pub const NO_LIBRARY_DATA: Code = Code::error("SIZ0008");

/// A timing table has an axis that is not an input slew or a load, an axis that is not positive
/// and increasing, or a value that is not finite.
pub const TABLE_UNUSABLE: Code = Code::error("SIZ0010");

/// The program of a plane fit did not finish.
pub const FIT_FAILED: Code = Code::error("SIZ0011");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NO_TRANSITION_LIMIT,
        summary: "input pin without a transition limit",
        explanation: "The input pin of an arc has no `max_transition` and the library has no `default_max_transition`. The slew limit is a constraint of the sizing problem and bounds the domain of the fits, so without it the model has no bound for the arc. The message names the cell and the pin. Severity: error.",
    },
    CodeInfo {
        code: GROUP_MISMATCH,
        summary: "cells of a group differ in arcs or tables, or the slew domain is empty",
        explanation: "The cells of one size group must have the same arcs (pins, kind, sense, condition) and, for each arc and output edge, a delay table; or the domain of input slews between the largest first slew of the tables and the smaller of the transition limit and the smallest last slew is empty. The fit over the sizes is not defined then. The message names the cell and what differs. Severity: error.",
    },
    CodeInfo {
        code: TIMING_LOOP,
        summary: "timing loop in the sizing network",
        explanation: "The pins of the network, with the net and arc edges of the model, have a cycle, so there is no order to time them in. The message gives the number of pins left. Severity: error.",
    },
    CodeInfo {
        code: NO_REFERENCE,
        summary: "group without a reference pin, or arc without an output slew table",
        explanation: "The size coordinate of a group is the capacitance of its first input pin with a capacitance; a group of several cells with none has no coordinate. An arc with a delay table but no transition table for the same edge has no slew model. The message names the cell. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY_DATA,
        summary: "library data missing for the sizing model",
        explanation: "A cell of a size group has no area, a reference pin capacitance that is not positive, or the group has no cell. The size coordinate and the area coefficient are not defined then. The message names the cell. Severity: error.",
    },
    CodeInfo {
        code: TABLE_UNUSABLE,
        summary: "timing table the sizing model cannot read",
        explanation: "A delay or transition table of an arc has an axis that is neither the input slew nor the load, an axis that is not positive and increasing (the fits take logarithms of both), a number of values that does not match its axes, or a value that is not finite. The message names the cell and the arc. The group has no model. Severity: error.",
    },
    CodeInfo {
        code: FIT_FAILED,
        summary: "plane fit of a table did not finish",
        explanation: "The linear program that fits one plane below the samples of a table did not finish (no feasible point, no least value, or the pivot limit). The message names the cell and the arc. The group has no bound. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_end_with_severity_and_have_the_prefix() {
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(name.starts_with("SIZ"), "{name}");
            assert!(c.explanation.ends_with("Severity: error."), "{name}");
            assert_eq!(c.explanation.matches("Severity:").count(), 1, "{name}");
        }
        assert_eq!(CODES.len(), 7);
    }
}
