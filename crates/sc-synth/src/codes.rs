//! The diagnostic codes of this crate.
//!
//! `SYN00xx` belong to the pass runner. `SYN01xx` are lowering, `SYN02xx` logic optimisation,
//! `SYN03xx` library and `dont_use`, `SYN04xx` mapping and `SYN05xx` netlist, import and check.

use sc_api::diag::{Code, CodeInfo};

/// The result of a pass fails the IR verifier.
pub const SYN0001: Code = Code::error("SYN0001");
/// The result of a pass does not refine its input.
pub const SYN0002: Code = Code::error("SYN0002");
/// The self-check cannot pair the result with its input.
pub const SYN0003: Code = Code::error("SYN0003");
/// The self-check cannot evaluate a module.
pub const SYN0004: Code = Code::error("SYN0004");
/// The self-check is off.
pub const SYN0005: Code = Code::note("SYN0005");
/// The input of a pass fails the IR verifier.
pub const SYN0006: Code = Code::error("SYN0006");
/// No usable cell implements a function the synthesis needs.
pub const SYN0301: Code = Code::error("SYN0301");
/// A cell that the RTL instantiates is not usable (no pass raises it yet).
pub const SYN0302: Code = Code::note("SYN0302");
/// A pattern of `synth.dont_use` is not valid.
pub const SYN0303: Code = Code::error("SYN0303");
/// The libraries have no usable inverter.
pub const SYN0304: Code = Code::error("SYN0304");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SYN0001,
        summary: "the result of a pass fails the verifier",
        explanation: "A synthesis pass finished, and the IR it left fails the IR verifier. The \
                      verifier diagnostics are reported first; the payload names the pass and \
                      the number of verifier errors. The pass is a bug. The IR is as it was \
                      before the pass. Severity: error.",
    },
    CodeInfo {
        code: SYN0002,
        summary: "the result of a pass does not refine its input",
        explanation: "The self-check ran the module before and after a pass on the same random \
                      patterns, and a value after the pass differs from the value before it on \
                      a bit that the value before cares about, or no longer cares about it. The \
                      message names the module, the compared value and the pattern; the payload \
                      holds both values. A pass may fix a don't-care bit but must keep every \
                      care bit. The pass is a bug. The IR is as it was before the pass. This is \
                      a check of our own work; sign-off is the external checker. Severity: \
                      error.",
    },
    CodeInfo {
        code: SYN0003,
        summary: "the self-check cannot pair the result with its input",
        explanation: "The self-check pairs modules by name, inputs and outputs by port name, and \
                      registers, latches, clock gates and instances by kind and position in \
                      their module. After the pass a module, a port or one of these ops is \
                      missing, was added, or has another width. A pass that adds or removes \
                      such an op cannot be compared by value and must not use this check. The \
                      message names the module and the unpaired object. The IR is as it was \
                      before the pass. Severity: error.",
    },
    CodeInfo {
        code: SYN0004,
        summary: "the self-check cannot evaluate a module",
        explanation: "The reference evaluator refused a module, before or after the pass, for \
                      example because of a combinational cycle. The message names the module \
                      and carries the evaluator message; the payload holds its code. The IR is \
                      as it was before the pass. Severity: error.",
    },
    CodeInfo {
        code: SYN0005,
        summary: "the self-check is off",
        explanation: "The knob `synth.self_check` is false, so the result of the pass was \
                      verified but not compared with its input. Turn the knob on for any run \
                      whose result is used. Severity: note.",
    },
    CodeInfo {
        code: SYN0006,
        summary: "the input of a pass fails the verifier",
        explanation: "A synthesis pass was given an IR that fails the IR verifier, so the pass \
                      did not run. The verifier diagnostics are reported first. An earlier step \
                      left a bad IR. The IR is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SYN0301,
        summary: "no usable cell implements a function",
        explanation: "A function that the synthesis must implement has no usable cell in the loaded libraries, in any input order or phase (no member of its NPN class). The message names the function and the number of inputs. A cell is usable when its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name, so a pattern that is too wide can cause this. Load a library that has a cell for the function, or narrow the patterns. Severity: error.",
    },
    CodeInfo {
        code: SYN0302,
        summary: "a cell that the RTL instantiates is not usable",
        explanation: "The RTL instantiates a library cell by name, and the cell is marked `dont_use` in Liberty or a pattern of `synth.dont_use` matches its name. The instance stays as written, because an explicit choice wins over `dont_use`: synthesis never replaces a cell that the design names, and never chooses it for another function. The message names the instance, the cell and the reason. No pass raises this note yet. Severity: note.",
    },
    CodeInfo {
        code: SYN0303,
        summary: "a dont_use pattern is not valid",
        explanation: "An entry of `synth.dont_use` is empty or ends in a lone backslash. A pattern is a cell name pattern: `*` stands for any run of characters, `?` for one character and a backslash makes the next character plain. The message names the position of the entry and its text. Fix the entry. Severity: error.",
    },
    CodeInfo {
        code: SYN0304,
        summary: "the libraries have no usable inverter",
        explanation: "No usable cell of the loaded libraries has one input and the negated input as its output. Mapping inserts inverters to fix the phase of a signal, so it cannot run. A cell is usable when its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name, so a pattern that is too wide can cause this. Severity: error.",
    },
];
