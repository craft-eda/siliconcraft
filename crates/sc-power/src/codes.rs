//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// The share of nets whose activity is a default.
pub const DEFAULTED: Code = Code::note("PWR0001");
/// A cell output has no logic function.
pub const NO_FUNCTION: Code = Code::warning("PWR0002");
/// A cell function has more variables than the method evaluates.
pub const TOO_MANY_VARS: Code = Code::warning("PWR0003");
/// The register activities did not settle.
pub const NOT_SETTLED: Code = Code::warning("PWR0004");
/// Nets on a combinational loop.
pub const LOOP: Code = Code::warning("PWR0005");
/// No clock is defined, so the default input density is 0.
pub const NO_CLOCK: Code = Code::note("PWR0006");
/// A clock has no period.
pub const CLOCK_PERIOD: Code = Code::warning("PWR0007");
/// Cell inputs are not connected.
pub const UNCONNECTED: Code = Code::note("PWR0008");
/// A user activity is not valid.
pub const BAD_ACTIVITY: Code = Code::error("PWR0009");
/// A user activity names a net the design does not have.
pub const UNKNOWN_NET: Code = Code::error("PWR0010");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("PWR0011");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: DEFAULTED,
        summary: "Share of nets with a default activity",
        explanation: "Reports how many nets took the default activity of an input port (the \
                      knobs `power.input_activity` and `power.input_duty`) because nothing \
                      else sets their activity: input ports without a user value, undriven \
                      nets, and the outputs of cells the method cannot evaluate. The message \
                      gives the count, the share of all nets and the number of nets of each \
                      source (default, clock, propagated, user). Severity: note.",
    },
    CodeInfo {
        code: NO_FUNCTION,
        summary: "Cell output without a logic function",
        explanation: "The Liberty cell has an output pin without a `function` that is not a \
                      constant tie output, so its activity cannot be derived from its inputs. \
                      The net takes the default activity of an input port. The message names \
                      the first cell and the number of nets. Severity: warning.",
    },
    CodeInfo {
        code: TOO_MANY_VARS,
        summary: "Cell function too large for the activity method",
        explanation: "The logic function of a cell output has more variables than the method \
                      evaluates exactly (12). The probability and the transition density need \
                      the function as a truth table, which grows with 2 to the power of the \
                      variables. The net takes the default activity of an input port. The \
                      message names the variables and the limit. Severity: warning.",
    },
    CodeInfo {
        code: NOT_SETTLED,
        summary: "Register activities did not settle",
        explanation: "The probabilities and densities of register outputs, which depend on \
                      their own fan-in, still changed by more than the tolerance after \
                      `power.max_passes` passes. The last pass is kept. The message gives the \
                      largest change. Severity: warning.",
    },
    CodeInfo {
        code: LOOP,
        summary: "Nets on a combinational loop",
        explanation: "Nets that lie on a combinational loop, or behind one, have no order in \
                      which their activity can be derived. They take the default activity of \
                      an input port. The message gives the count. Severity: warning.",
    },
    CodeInfo {
        code: NO_CLOCK,
        summary: "No clock for the default input activity",
        explanation: "The default input activity is given in transitions per clock cycle, and \
                      the constraints define no clock, so there is no period to turn it into a \
                      density. The default input density is 0. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_PERIOD,
        summary: "Clock without a period",
        explanation: "A clock has no finite period, so the toggle rate of its nets cannot be \
                      derived. Its source net is treated as a net without a clock. The message \
                      names the clock. Severity: warning.",
    },
    CodeInfo {
        code: UNCONNECTED,
        summary: "Cell inputs not connected",
        explanation: "Inputs of cells that a function reads are not connected to a net. They \
                      take the probability 0.5 and the density 0. The message gives the \
                      count. Severity: note.",
    },
    CodeInfo {
        code: BAD_ACTIVITY,
        summary: "Activity value not valid",
        explanation: "A user activity has a density that is negative or not finite, or a \
                      probability outside 0 to 1. The message names the net and the value. \
                      Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_NET,
        summary: "Activity for an unknown net",
        explanation: "A user activity names a net that is not a net of the flat design below \
                      the top module. The message gives the net identifier. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "No library set",
        explanation: "The design has no library set, so the logic functions of its cells are \
                      unknown and no activity can be derived. Load the libraries first. \
                      Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn power_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid(), "{s}");
            assert!(s.starts_with("PWR"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            let sev = format!("{:?}", c.severity()).to_lowercase();
            let want = format!("Severity: {sev}.");
            assert!(c.explanation.ends_with(&want), "{s}");
        }
        assert_eq!(CODES.len(), 11);
    }
}
