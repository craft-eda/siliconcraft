//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// A solver call used its conflict budget without an answer.
pub const EXHAUSTED: Code = Code::warning("SAT0001");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[CodeInfo {
    code: EXHAUSTED,
    summary: "conflict budget exhausted",
    explanation: "A solver call used all the conflicts its budget allows and found no answer: the \
                  query is undecided. Budgets count conflicts, not time, so the same input stops \
                  at the same point on every machine. Severity: warning.",
}];
