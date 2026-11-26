//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// An arc has a negative slope in the load of its fitted delay.
pub const NEGATIVE_LOAD_SLOPE: Code = Code::error("SIZ0001");

/// An arc has a negative slope in the load of its fitted output slew.
pub const NEGATIVE_SLEW_LOAD_SLOPE: Code = Code::error("SIZ0002");

/// An input pin has no transition limit.
pub const NO_TRANSITION_LIMIT: Code = Code::error("SIZ0003");

/// The cells of a group do not have the same arcs and fits, or the slew domain is empty.
pub const GROUP_MISMATCH: Code = Code::error("SIZ0004");

/// The network has a timing loop.
pub const TIMING_LOOP: Code = Code::error("SIZ0005");

/// A group has no reference pin, or an arc has no output slew fit.
pub const NO_REFERENCE: Code = Code::error("SIZ0006");

/// An arc has a negative input slew term in its fitted output slew.
pub const NEGATIVE_SLEW_TERM: Code = Code::error("SIZ0007");

/// The library gives no area, no positive capacitance or no cell for a group.
pub const NO_LIBRARY_DATA: Code = Code::error("SIZ0008");

/// A fitted delay falls in the input slew on its sampled range.
pub const SLEW_PART_FALLS: Code = Code::error("SIZ0009");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NEGATIVE_LOAD_SLOPE,
        summary: "fitted delay with a negative load slope",
        explanation: "The fitted delay line of an arc has a negative slope `b` in the gain (the library keeps such a fit and reports it as `LB0034`). The sizing model bounds the load term from below by a positive coefficient, so a negative slope has no bound in this model. The message names the cell and the arc. The group has no bound. Severity: error.",
    },
    CodeInfo {
        code: NEGATIVE_SLEW_LOAD_SLOPE,
        summary: "fitted output slew with a negative load slope",
        explanation: "The fitted output slew line of an arc has a negative slope `g` in the gain. The sizing model bounds the load term of the output slew from below by a positive coefficient, so a negative slope has no bound in this model. The message names the cell and the arc. The group has no bound. Severity: error.",
    },
    CodeInfo {
        code: NO_TRANSITION_LIMIT,
        summary: "input pin without a transition limit",
        explanation: "The input pin of an arc has no `max_transition` and the library has no `default_max_transition`. The slew limit is a constraint of the sizing problem and bounds the domain of the slew minorants, so without it the model has no bound for the arc. The message names the cell and the pin. Severity: error.",
    },
    CodeInfo {
        code: GROUP_MISMATCH,
        summary: "cells of a group differ in arcs or fits, or the slew domain is empty",
        explanation: "The cells of one size group must have the same arcs (pins, kind, sense, condition) and, for each arc and output edge, a delay fit; or the domain of input slews between the smallest sampled slew and the smaller of the transition limit and the largest sampled slew is empty. The envelope over the sizes is not defined then. The message names the cell and what differs. Severity: error.",
    },
    CodeInfo {
        code: TIMING_LOOP,
        summary: "timing loop in the sizing network",
        explanation: "The pins of the network, with the net and arc edges of the model, have a cycle, so there is no order to time them in. The message gives the number of pins left. Severity: error.",
    },
    CodeInfo {
        code: NO_REFERENCE,
        summary: "group without a reference pin, or arc without an output slew fit",
        explanation: "The size coordinate of a group is the capacitance of its first input pin with a capacitance; a group of several cells with none has no coordinate. An arc with a delay fit but no output slew fit for the same edge has no slew model. The message names the cell. Severity: error.",
    },
    CodeInfo {
        code: NEGATIVE_SLEW_TERM,
        summary: "fitted output slew with a negative input slew term",
        explanation: "The fitted output slew line of an arc has a negative slope `k` in the input slew (the library removes such a term and reports it as `LB0129`, so a library built by it never has one). The model needs `k >= 0` to keep its lower bounds. The message names the cell and the arc. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY_DATA,
        summary: "library data missing for the sizing model",
        explanation: "A cell of a size group has no area, a reference pin capacitance that is not positive, or an arc has no gain capacitance, or the group has no cell. The size coordinate and the area coefficient are not defined then. The message names the cell. Severity: error.",
    },
    CodeInfo {
        code: SLEW_PART_FALLS,
        summary: "fitted delay falls in the input slew",
        explanation: "The slew part of a fitted delay, `c*s + e*ln(s)`, has a negative slope at an end of the sampled slew range of the fit (the library keeps such a fit and reports it as `LB0034`). Each size clips the slew to its own sampled range, so the lower bounds of the sizing model hold only for fits that do not fall in the slew. The message names the cell and the arc. The group has no bound. Severity: error.",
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
        assert_eq!(CODES.len(), 9);
    }
}
