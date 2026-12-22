//! The diagnostic codes of this crate (`WLN0001` to `WLN0099`).

use sc_api::diag::{Code, CodeInfo};

/// The top module is not a module with a body in the Word IR.
pub const WLN0001: Code = Code::error("WLN0001");
/// A `clock_gate`, which has no Lean semantics.
pub const WLN0002: Code = Code::error("WLN0002");
/// A combinational cycle that no split of an instance breaks.
pub const WLN0003: Code = Code::error("WLN0003");
/// A module with `inout` ports or wires.
pub const WLN0004: Code = Code::error("WLN0004");
/// An instance of a library module.
pub const WLN0005: Code = Code::error("WLN0005");
/// The registers and write ports below the top use more than one clock.
pub const WLN0006: Code = Code::error("WLN0006");

/// A `latch`, which needs the real time of the clock edges.
pub const WLN0007: Code = Code::error("WLN0007");
/// The clock of a register or write port is not a top input port or its inverse.
pub const WLN0008: Code = Code::error("WLN0008");
/// An `undef` that is not read by exactly one operand slot.
pub const WLN0009: Code = Code::error("WLN0009");
/// The Word IR is not one that the verifier accepts.
pub const WLN0010: Code = Code::error("WLN0010");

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
        summary: "a clock_gate has no Lean semantics",
        explanation: "The Lean export covers the combinational ops, `reg`, `memory` with its \
                      ports and `inst` of a module. A `clock_gate` has no definition in the \
                      Lean library, and the export does not guess one. The message names \
                      the module, the value and the op. Severity: error.",
    },
    CodeInfo {
        code: WLN0003,
        summary: "a combinational cycle in a module",
        explanation: "The ops of the module have no order in which each op comes after the \
                      combinational ops it reads, so there is no straight-line `step`, \
                      although the export has split every instance on the cycle by the input \
                      ports that each output of the callee reads. A cycle of the word graph \
                      that no instance on it can break is refused, also one that has no \
                      cycle of bits. The message names the module and a value on the cycle. \
                      Severity: error.",
    },
    CodeInfo {
        code: WLN0004,
        summary: "a module with inout ports",
        explanation: "A module on the path from the top has `inout` ports. The Lean model has \
                      no wires and no pads. The message names the module. Severity: error.",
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
                      clock is followed through `freeze`, `bitcast`, `not` and the ports of \
                      instances; the `not` of a port is the other edge of the same port, \
                      so it is another clock), so the steps of the model would not be the \
                      behaviour of the module. The message names the clocks found. Severity: \
                      error.",
    },
    CodeInfo {
        code: WLN0007,
        summary: "a latch",
        explanation: "A `latch` that is not the enable latch of a `clock_gate` is transparent \
                      for a time that depends on the real time of the clock edges, and one \
                      step of the Lean model is one clock period with no time inside it. The \
                      export refuses every `latch`. The message names the module and the \
                      latch. Severity: error.",
    },
    CodeInfo {
        code: WLN0008,
        summary: "a clock that is not a top input port",
        explanation: "The clock of a `reg` or `write_port` of a module below the top, or an \
                      instance port that carries the clock of one, is neither an input port of \
                      the module nor the `not` of one (through `freeze`, `bitcast` and the \
                      ports of instances). A constant, an `undef` or a value computed in the \
                      module is a clock whose edges the one-step model does not know. The \
                      message names the module, the register or instance, and the value. \
                      Severity: error.",
    },
    CodeInfo {
        code: WLN0009,
        summary: "an undef that is not read exactly once",
        explanation: "Each `undef` is one field of `Free`, which is right only when one \
                      operand slot reads it (`sc_word::check_undef_single_use`): with two \
                      readers the format gives each its own free choice. The message gives \
                      the diagnostic of the check. Severity: error.",
    },
    CodeInfo {
        code: WLN0010,
        summary: "the Word IR is not a verified one",
        explanation: "`export` takes a Word IR that the verifier accepted, and this one \
                      breaks a rule of the verifier that the export relies on: an operand \
                      that is no value of a live op of the module, an op of a shape that the \
                      format does not allow, a recursive hierarchy or an instance of a \
                      module that is not exported. The message names the module and the \
                      fault. Run the verifier on the Word IR. Severity: error.",
    },
];
