//! The diagnostic codes of this crate (`WLN0001` to `WLN0099`).

use sc_api::diag::{Code, CodeInfo};

/// The top module is not a module with a body in the Word IR.
pub const WLN0001: Code = Code::error("WLN0001");
/// An op has no Lean semantics yet.
pub const WLN0002: Code = Code::error("WLN0002");
/// A combinational cycle.
pub const WLN0003: Code = Code::error("WLN0003");
/// A module with `inout` ports or wires.
pub const WLN0004: Code = Code::error("WLN0004");
/// An instance of a library module.
pub const WLN0005: Code = Code::error("WLN0005");
/// The registers and write ports of the top use more than one clock.
pub const WLN0006: Code = Code::error("WLN0006");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: WLN0001,
        summary: "the top module is not a module of the Word IR",
        explanation: "No module with a body has the name given as the top, or the module of that \
                      name is a library module. The message names the module that was asked \
                      for. Name a module that the text defines. Severity: error.",
    },
    CodeInfo {
        code: WLN0002,
        summary: "an op has no Lean semantics",
        explanation: "The Lean export covers the combinational ops, `reg`, `latch`, `memory` \
                      with its ports and `inst` of a module. An op of another kind, such as a \
                      `clock_gate`, has no definition in the Lean library, and the export does \
                      not guess one. The message names the module, the value and the op. \
                      Severity: error.",
    },
    CodeInfo {
        code: WLN0003,
        summary: "a combinational cycle in a module",
        explanation: "The ops of the module have no order in which each op comes after the \
                      combinational ops it reads, so there is no straight-line `step`. The \
                      export refuses a cycle, also one of the word graph that has no cycle of \
                      bits. The message names the module and a value on the cycle. \
                      Severity: error.",
    },
    CodeInfo {
        code: WLN0004,
        summary: "a module with inout ports",
        explanation: "A module on the path from the top has `inout` ports or an attach list. \
                      The Lean model has no wires and no pads. The message names the module. \
                      Severity: error.",
    },
    CodeInfo {
        code: WLN0005,
        summary: "an instance of a library module",
        explanation: "The text form gives a library module no function: the result of its \
                      instance is a free value in every step, and the Lean export has no \
                      field for it. The message names the module, the instance and the \
                      cell. Severity: error.",
    },
    CodeInfo {
        code: WLN0006,
        summary: "more than one clock below the top",
        explanation: "One step of the Lean model is one clock period, and every `reg` and \
                      `write_port` takes its edge in each step. The registers and write ports \
                      of the top and of the instances below it do not all take one clock (a \
                      clock is followed through `freeze`, `bitcast` and the ports of \
                      instances), so the steps of the model would not be the \
                      behaviour of the module. The message names the clocks found. Severity: \
                      error.",
    },
];
