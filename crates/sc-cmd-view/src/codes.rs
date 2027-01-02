//! Diagnostic codes raised only by the design inspection and hierarchy view commands (`APP`).

use craft_api::diag::{Code, CodeInfo};

/// A design query would do more work than its budget.
pub const INSPECT_BUDGET: Code = Code::error("APP1417");
/// The name index of the design cannot be built.
pub const INSPECT_INDEX: Code = Code::error("APP1419");
/// A query about the hierarchy of a design that has no recorded hierarchy.
pub const HIER_NONE: Code = Code::error("APP1423");
/// The recorded hierarchy of a design is not a tree.
pub const HIER_MALFORMED: Code = Code::error("APP1424");

/// Metadata for every code in this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: INSPECT_BUDGET,
        summary: "a design query would do more work than its budget",
        explanation: "`design.find` walks the name index of the design, and every key and every transition of the pattern automaton it visits is counted. The walk stopped because it would visit more than `work`, or than the bound of the server. Ask for fewer kinds, a pattern with a longer literal start (`lsu*` walks only the names under it), a later cursor, or raise `work` up to the bound. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_INDEX,
        summary: "the name index of the design cannot be built",
        explanation: "The name index that `design.find` and `design.object` read could not be built from the design: it has more names than the index takes (134 million), an instance tree that reaches a module by more than a million paths, or a chunk of rows with more than 4 GiB of name bytes, or the index builder failed. The message names the cause. The request is fine; the design is not for this index. Severity: error.",
    },
    CodeInfo {
        code: HIER_NONE,
        summary: "the design has no recorded hierarchy",
        explanation: "A query about the hierarchy (`design.object` or `design.find` on `hier_node`, `view.colour` or `view.select` with a change, `timing.slack` with `scope`) was made on a design that `design.flatten` has not flattened, so there is no instance tree to read. The call had no effect. Run `design.flatten` first. Severity: error.",
    },
    CodeInfo {
        code: HIER_MALFORMED,
        summary: "the recorded hierarchy is not a tree",
        explanation: "The instance tree that `design.flatten` recorded has a node whose parent is not above it or a top that has a parent, so the hierarchy index cannot be built. The design is damaged, not the request. Report it with the design. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_codes_are_valid() {
        for info in CODES {
            let s = info.code.as_str();
            assert!(s.starts_with("APP"), "{s}");
            let sev = match info.code.severity().expect("code has severity") {
                craft_api::diag::Severity::Error => "error",
                craft_api::diag::Severity::Warning => "warning",
                craft_api::diag::Severity::Note => "note",
            };
            let suffix = format!("Severity: {sev}.");
            assert!(
                info.explanation.ends_with(&suffix),
                "{s}: {}",
                info.explanation
            );
        }
        assert_eq!(CODES.len(), 4);
    }
}
