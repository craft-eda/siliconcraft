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
];
