//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A tree of stages is malformed, or the stage model gave a result that does not fit it.
pub const BAD_STAGE_TREE: Code = Code::error("BUF0001");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[CodeInfo {
    code: BAD_STAGE_TREE,
    summary: "stage tree malformed",
    explanation: "The model of a tree of stages (`sc_buffer::tree::evaluate`) refused its input: \
                  a sink names a buffer that the tree does not have, a buffer is the sink of two \
                  stages (or of one stage twice), or the stage model gave a different number of \
                  per-sink wire results than the stage has sinks. The message names the stage \
                  and the fault. A caller that builds the tree from a net or a plan has a bug: \
                  report the message. Severity: error.",
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_end_with_severity() {
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(name.starts_with("BUF"), "{name}");
            assert!(c.explanation.ends_with("Severity: error."), "{name}");
            assert_eq!(c.explanation.matches("Severity:").count(), 1, "{name}");
        }
        assert_eq!(CODES.len(), 1);
    }
}
