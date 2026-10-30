//! The diagnostic codes of this crate (`EQV0100` to `EQV0199`).

use sc_api::diag::{Code, CodeInfo};

/// A slang construct that the RTL mapping does not support.
pub const EQV0101: Code = Code::error("EQV0101");
/// A slang kind that is not in the inventory of the pinned slang.
pub const EQV0102: Code = Code::error("EQV0102");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0101,
        summary: "slang construct not supported by the RTL mapping",
        explanation: "The golden design uses a construct, named by its slang enum and value \
                      such as `StatementKind::Case`, that is in the inventory of the pinned \
                      slang but that the equivalence RTL mapping does not support. The \
                      equivalence check refuses the design instead of guessing a meaning. \
                      Rewrite the construct, or wait for the mapping to support it. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0102,
        summary: "slang kind not in the inventory",
        explanation: "The slang output names a kind, as an enum and a value, that is not in \
                      the inventory of the pinned slang (`data/slang-kinds.tsv`). The output \
                      comes from another slang than the pinned one, or the inventory is out of \
                      date: run `cargo xtask equiv kinds` under `nix develop .#synth`. \
                      Severity: error.",
    },
];
