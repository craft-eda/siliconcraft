//! The diagnostic codes of this crate (`WIV0001` to `WIV0099`).

use sc_api::diag::{Code, CodeInfo};

/// A port named by the specification is missing or has the wrong shape.
pub const WIV0001: Code = Code::error("WIV0001");
/// The registers of the model are not the registers of the Lean layout.
pub const WIV0002: Code = Code::error("WIV0002");
/// The model checker did not give an answer.
pub const WIV0003: Code = Code::error("WIV0003");
/// The certificate is not a state invariant over the registers of the design.
pub const WIV0004: Code = Code::error("WIV0004");
/// The Lean toolchain did not run.
pub const WIV0005: Code = Code::error("WIV0005");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: WIV0001,
        summary: "a port of the specification is missing or has the wrong shape",
        explanation: "The clock, the reset or the property port named for the invariant is not \
                      a port of the top module, has the wrong direction, or the clock or reset \
                      is not one bit wide. The message names the port. Severity: error.",
    },
    CodeInfo {
        code: WIV0002,
        summary: "the model registers do not match the Lean state",
        explanation: "The registers that the equivalence model flattens from the Word IR do \
                      not have the count and the widths of the registers that the Lean export \
                      lists for the same design, so a latch of the AIG cannot be named as a \
                      bit of the Lean state. The message names the first difference. \
                      Severity: error.",
    },
    CodeInfo {
        code: WIV0003,
        summary: "the model checker gave no answer",
        explanation: "The model checker could not be started, exited with an error, or printed \
                      something other than one of the three answers. The message gives the \
                      reason. Severity: error.",
    },
    CodeInfo {
        code: WIV0004,
        summary: "the certificate is not a state invariant",
        explanation: "The certificate of the model checker cannot be read, or the lemmas in it \
                      read an input or a latch that is not a register of the design (an \
                      auxiliary latch), so they are not a predicate on the Lean state. The \
                      message names the reason. Severity: error.",
    },
    CodeInfo {
        code: WIV0005,
        summary: "the Lean toolchain did not run",
        explanation: "`lake` or `lean` could not be started, or the library `ScWord` did not \
                      build. A Lean file that is rejected is a result, not this error. \
                      Severity: error.",
    },
];
