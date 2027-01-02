//! The diagnostic codes of this crate (`EQV0200` to `EQV0299`).

use craft_api::diag::{Code, CodeInfo};

/// The top module is not in the Word IR.
pub const EQV0212: Code = Code::error("EQV0212");
/// The name of a register is not in the name grammar.
pub const EQV0213: Code = Code::note("EQV0213");
/// A library module that Liberty names as a clock gate does not have the pins of the gate.
pub const EQV0214: Code = Code::error("EQV0214");
/// The reset value of an asynchronous reset is not a constant.
pub const EQV0215: Code = Code::error("EQV0215");
/// An op of the Word IR does not have the shape its verifier guarantees.
pub const EQV0216: Code = Code::error("EQV0216");
/// The check for combinational cycles is over its bound.
pub const EQV0217: Code = Code::error("EQV0217");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0212,
        summary: "top module not found in the Word IR",
        explanation: "No module of the Word IR has the name given as the top, or the module of \
                      that name is a library module. The message names the module that was \
                      asked for. Name a module that the text defines. Severity: error.",
    },
    CodeInfo {
        code: EQV0213,
        summary: "register name not in the name grammar",
        explanation: "The name of a register, latch or clock gate does not parse with the name \
                      grammar of the format page. The register keeps an internal name, and the \
                      name is not used to pair registers of the two sides. The message names \
                      the module, the name and the place where it stops parsing. \
                      Severity: note.",
    },
    CodeInfo {
        code: EQV0214,
        summary: "library clock gate without the pins of the gate",
        explanation: "A library module of the Word IR has the name of a clock gate cell of the \
                      Liberty library, but its ports do not hold the clock and enable inputs \
                      and the gated clock output that the library marks, with those \
                      directions, so the instance cannot become a clock gate. The message \
                      names the cell and the missing pin. Make the library module list the \
                      pins of the cell, or use the library that the module was made from. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0215,
        summary: "asynchronous reset value is not a constant",
        explanation: "A register with an asynchronous reset has a reset value that is not the \
                      result of a constant op. The model keeps the value of an asynchronous \
                      reset as a constant. The message names the module. Severity: error.",
    },
    CodeInfo {
        code: EQV0216,
        summary: "Word IR op has an unexpected shape",
        explanation: "An op of the Word IR has an operand count, register flags or predicate \
                      that the verifier of the Word IR refuses, so the IR did not come through \
                      the verifier. The message names the module and the op. Run the verifier \
                      on the IR, or build it with the checked builders. Severity: error.",
    },
    CodeInfo {
        code: EQV0217,
        summary: "check for combinational cycles over its bound",
        explanation: "The check of the Word IR for combinational cycles builds a graph with a \
                      node for each bit of the values that a cycle through instances could take, \
                      and stops at 2^27 nodes or edges. It says nothing about a cycle then: the \
                      module may have none. The message names the module and what there is too \
                      much of. The design is too large for the check: check a module below the \
                      top. \
                      Severity: error.",
    },
];
