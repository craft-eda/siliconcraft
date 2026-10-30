//! The diagnostic codes of this crate (`EQV0200` to `EQV0299`).

use sc_api::diag::{Code, CodeInfo};

/// A construct is outside the one-clock subset.
pub const EQV0211: Code = Code::error("EQV0211");
/// The top module is not in the Word IR.
pub const EQV0212: Code = Code::error("EQV0212");
/// The name of a register is not in the name grammar.
pub const EQV0213: Code = Code::note("EQV0213");
/// The reset value of an asynchronous reset is not a constant.
pub const EQV0215: Code = Code::error("EQV0215");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0211,
        summary: "Word IR construct outside the one-clock subset",
        explanation: "The module holds a construct that the one-clock mapping does not cover: \
                      a latch that is not the enable latch of a clock gate. The message names \
                      the module and the construct. Remove the construct or wait for the mode \
                      that covers it. Severity: error.",
    },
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
        explanation: "The name of a register or clock gate does not parse with the name \
                      grammar of the format page. The register keeps an internal name, and the \
                      name is not used to pair registers of the two sides. The message names \
                      the module, the name and the place where it stops parsing. \
                      Severity: note.",
    },
    CodeInfo {
        code: EQV0215,
        summary: "asynchronous reset value is not a constant",
        explanation: "A register with an asynchronous reset has a reset value that is not the \
                      result of a constant op. The model keeps the value of an asynchronous \
                      reset as a constant. The message names the module. Severity: error.",
    },
];
