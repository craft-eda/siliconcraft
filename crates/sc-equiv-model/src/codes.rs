//! The diagnostic codes of this crate (`EQV0300` to `EQV0399`).

use sc_api::diag::{Code, CodeInfo};

/// A width does not fit.
pub const EQV0301: Code = Code::error("EQV0301");
/// A signal has two drivers.
pub const EQV0302: Code = Code::error("EQV0302");
/// A combinational loop.
pub const EQV0303: Code = Code::error("EQV0303");
/// A signal is read but not driven.
pub const EQV0304: Code = Code::error("EQV0304");
/// An id names nothing.
pub const EQV0305: Code = Code::error("EQV0305");
/// The hierarchy is recursive.
pub const EQV0306: Code = Code::error("EQV0306");
/// An op has the wrong number of operands.
pub const EQV0307: Code = Code::error("EQV0307");
/// An instance connection does not match the ports of its callee.
pub const EQV0308: Code = Code::error("EQV0308");

/// A module has two ports with the same name.
pub const EQV0309: Code = Code::error("EQV0309");
/// A declared name holds another number of bits than its signal, register or latch.
pub const EQV0310: Code = Code::error("EQV0310");
/// An x or z is used where IEEE 1364.1-2002 clause 5.5 does not allow it.
pub const EQV0311: Code = Code::error("EQV0311");

/// A select form does not fit its op.
pub const EQV0312: Code = Code::error("EQV0312");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0301,
        summary: "width mismatch in the model",
        explanation: "A signal, an operand, a register field, a constant or an instance \
                      connection has a width that the model rules do not allow, such as the two \
                      operands of an add with different widths, a register whose data input is \
                      narrower than its stored value, or a signal of width 0. The message \
                      names the module, the item and both widths. Fix the mapping that built the model. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0302,
        summary: "signal with two drivers",
        explanation: "A signal of a module is driven twice: by input ports, node results, \
                      register or latch outputs, gated clocks or instance outputs. Every signal \
                      has exactly one driver. The message names the module, the signal and the \
                      drivers. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0303,
        summary: "combinational loop in the model",
        explanation: "The signals of a module depend on each other through nodes, gated clocks \
                      and instances without passing a register or a latch. The message lists the \
                      signals of the loop. A loop has no value in a step, so the model is \
                      refused. Severity: error.",
    },
    CodeInfo {
        code: EQV0304,
        summary: "signal read but not driven",
        explanation: "A signal that an operand, a register field, an output port or an instance \
                      input reads has no driver. The message names the module, the signal and \
                      its first reader. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0305,
        summary: "model id names nothing",
        explanation: "A signal id, a module id or the top module of a model is outside the \
                      table it indexes. The message names the module, the item and the id. This \
                      is a bug in the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0306,
        summary: "recursive module hierarchy",
        explanation: "A module instantiates itself, directly or through other modules. The \
                      message gives the chain of module names. A model has a finite hierarchy. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0307,
        summary: "wrong operand count in the model",
        explanation: "An op has a number of operands that its rule does not allow, such as an \
                      add with three operands or a concat with none. The message names the \
                      module, the node, the op and both counts. Fix the mapping that built the \
                      model. Severity: error.",
    },
    CodeInfo {
        code: EQV0308,
        summary: "instance connection does not match the callee",
        explanation: "An instance of a module of the model binds a port that the callee does \
                      not have, binds a port twice, leaves a port of the callee unbound or binds \
                      it with the other direction. The message names the module, the instance \
                      and the port. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0309,
        summary: "two ports of a module share a name",
        explanation: "Two ports of a module, inputs or outputs, have the same declared name. \
                      Instances and the pairing of the top ports bind by name, so a name must \
                      name one port. The message names the module, the name and both port \
                      positions. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0310,
        summary: "declared name holds another number of bits than its item",
        explanation: "The declared name of a signal, a register or a latch holds a number of \
                      bits that differs from the width of the item, or more than 2^64 bits. The \
                      message names the module, the item, its width and the number of bits of \
                      the name. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0311,
        summary: "x or z used where IEEE 1364.1-2002 clause 5.5 does not allow it",
        explanation: "The model has no z rail (IEEE 1364.1-2002 5.5, p. 14): a run-time value \
                      is 0, 1 or x, x as a primary on the right side of an assignment is a \
                      don't care, and a z may only be a primary that infers a three-state \
                      driver or, as a wildcard, a bit of a `casez`, `casex` or `case inside` \
                      label or of the constant right operand of `==?` and `!=?`. A z value (a \
                      constant with a z bit, a three-state driver output, or any input of a \
                      design that has a three-state driver) reaches an operator, a condition \
                      or a dynamic slice index, or a label of a plain `case` has an x or z bit \
                      that no wildcard covers. The message names the module node, the op, the \
                      operand or the label and the lowest bit. Rewrite the source without the \
                      x or z use. Severity: error.",
    },
    CodeInfo {
        code: EQV0312,
        summary: "select form does not fit the op",
        explanation: "A two-way mux has the Case form, or an n-way select has the Cond or If \
                      form. A `case` is one n-way select, never a chain of two-way muxes: the \
                      chain merges branches that the selector cannot reach. The message names \
                      the module, the node and the form. Fix the mapping that built the model. \
                      Severity: error.",
    },
];
