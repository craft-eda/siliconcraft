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

/// An input port of the monitor names no register or port of the design, or a bit range it
/// does not have.
pub const WIV0006: Code = Code::error("WIV0006");
/// The width of an input port of the monitor differs from the bits it is bound to.
pub const WIV0007: Code = Code::error("WIV0007");
/// The monitor holds state.
pub const WIV0008: Code = Code::error("WIV0008");
/// The monitor has no property output.
pub const WIV0009: Code = Code::error("WIV0009");
/// A module of the monitor has the name of a module of the design.
pub const WIV0010: Code = Code::error("WIV0010");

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
    CodeInfo {
        code: WIV0006,
        summary: "a monitor input names nothing in the design",
        explanation: "An input port of the monitor module is bound by its name to a bit range \
                      of the design (`reg:<path>`, `in:<port>` or `out:<port>`, optionally \
                      `#<row>` and `@<hi>:<lo>`, see the crate page). The name is not of that \
                      form, names no register or no port of the top module (the clock port has \
                      no value), names a register by a path that more than one register has, \
                      or asks for bits past the end. The message names the port and the \
                      reason. Severity: error.",
    },
    CodeInfo {
        code: WIV0007,
        summary: "a monitor input has another width than its binding",
        explanation: "An input port of the monitor is bound to a register, a port or a bit range \
                      of a different number of bits than the port has. The message gives both \
                      widths. Severity: error.",
    },
    CodeInfo {
        code: WIV0008,
        summary: "the monitor holds state",
        explanation: "The monitor module, or a module below it, has a register, latch or \
                      memory. A monitor is a combinational predicate over the current values of \
                      the design; a history would be a part of the design. Severity: error.",
    },
    CodeInfo {
        code: WIV0009,
        summary: "the monitor has no property output",
        explanation: "Every output of the monitor whose name does not start with `assume_` is \
                      a property. The monitor has none, so there is nothing to prove. \
                      Severity: error.",
    },
    CodeInfo {
        code: WIV0010,
        summary: "a monitor module is named like a design module",
        explanation: "The Lean export puts each module in a namespace of its name, and the \
                      monitor is exported into the same file as the design. A module of the \
                      monitor has the name of a module of the design. Severity: error.",
    },
];
