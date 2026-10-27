//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// An internal invariant of the timer is broken.
pub const INVARIANT: Code = Code::error("TIM0001");
/// The timer state belongs to another design generation.
pub const STALE: Code = Code::error("TIM0002");
/// A FLUTE lookup table file is missing data or malformed.
pub const LUT_DATA: Code = Code::error("TIM0402");

/// Arcs with a delay table but no delay fit read their tables in estimate mode.
pub const NO_FIT: Code = Code::note("TIM0302");
/// Delay queries lay outside the fit range of their arc.
pub const OUT_OF_FIT_RANGE: Code = Code::note("TIM0303");
/// An arc kind that M1a does not time.
pub const ARC_KIND_NOT_TIMED: Code = Code::note("TIM0304");

/// A delay table has no transition table for the same edge.
pub const TRANSITION_MISSING: Code = Code::error("TIM0305");
/// A table uses a variable that its table kind does not allow.
pub const TABLE_VAR_NOT_ALLOWED: Code = Code::error("TIM0306");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: INVARIANT,
        summary: "internal timer invariant broken",
        explanation: "The timer found a state that its own rules rule out, such as an index \
                      outside its table. This is a bug in the timer, not in the design. Report \
                      it with the message. Severity: error.",
    },
    CodeInfo {
        code: STALE,
        summary: "timer state belongs to another design generation",
        explanation: "The timer was built for one version of the design and was asked to answer \
                      for another, for example after a compaction renumbered the IDs. Rebuild \
                      the timer from the current design. Severity: error.",
    },
    CodeInfo {
        code: NO_FIT,
        summary: "arcs without a delay fit read their tables",
        explanation: "Some arcs have a delay table but no delay fit, for example an arc with a \
                      table for one output edge only, which the fit needs for both. In estimate \
                      mode these arcs read their tables, with linear extrapolation and no \
                      clamping. The message gives the count and names the first arcs. \
                      Severity: note.",
    },
    CodeInfo {
        code: OUT_OF_FIT_RANGE,
        summary: "delay queries outside the fit range",
        explanation: "Some delay queries in estimate mode had a gain or an input slew outside \
                      the range the fit of their arc was sampled on. The gain is clamped to the \
                      range and the slew is clipped to it. The message gives the count. \
                      Severity: note.",
    },
    CodeInfo {
        code: ARC_KIND_NOT_TIMED,
        summary: "arc kind not timed in M1a",
        explanation: "The library has arcs of a kind that the timer does not time: recovery and \
                      removal checks (#123), minimum pulse width and non-sequential checks \
                      (#124). The message gives the kind and the count. Severity: note.",
    },
    CodeInfo {
        code: TRANSITION_MISSING,
        summary: "delay table without transition table",
        explanation: "An arc has a delay table (cell_rise or cell_fall) but no transition table \
                      (rise_transition or fall_transition) for the same edge. The reference \
                      requires them together. The message names the cell, the arc and the \
                      tables. Add the transition table to the library. Severity: error.",
    },
    CodeInfo {
        code: TABLE_VAR_NOT_ALLOWED,
        summary: "table variable not allowed for the table kind",
        explanation: "A table axis has a variable that the reference does not allow for that \
                      kind of table: a delay or transition table takes the input transition and \
                      the output load, a constraint table the constrained and the related pin \
                      transition. The message names the cell, the arc, the table and the \
                      variable. Correct the template in the library. Severity: error.",
    },
    CodeInfo {
        code: LUT_DATA,
        summary: "FLUTE lookup table data missing or malformed",
        explanation: "A FLUTE lookup table file (`POWV9.dat` or `POST9.dat`) ends early, lacks a \
                      section or holds a value the format does not allow. The message names the \
                      file, the line and the byte offset of the first fault. The files come \
                      from the pinned fetch in `nix/flute-tables.nix`; rebuild inside `nix \
                      develop` and report the message if they are unchanged. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_registered_once_and_end_with_severity() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(name.starts_with("TIM"), "{name}");
            assert!(seen.insert(name.to_owned()), "duplicate {name}");
            assert!(!c.summary.is_empty(), "{name}");
            let last = c.explanation.rsplit(". ").next().unwrap_or_default();
            let sev = match c.severity() {
                sc_api::diag::Severity::Error => "error",
                sc_api::diag::Severity::Warning => "warning",
                sc_api::diag::Severity::Note => "note",
            };
            assert_eq!(last, format!("Severity: {sev}."), "{name}");
            assert_eq!(c.explanation.matches("Severity:").count(), 1, "{name}");
        }
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            [
                "TIM0001", "TIM0002", "TIM0302", "TIM0303", "TIM0304", "TIM0305", "TIM0306",
                "TIM0402"
            ]
        );
    }
}
