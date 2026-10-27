//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// An internal invariant of the timer is broken.
pub const INVARIANT: Code = Code::error("TIM0001");
/// The timer state belongs to another design generation.
pub const STALE: Code = Code::error("TIM0002");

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
            assert_eq!(last, "Severity: error.", "{name}");
            assert_eq!(c.explanation.matches("Severity:").count(), 1, "{name}");
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), ["TIM0001", "TIM0002"]);
    }
}
