//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// The input is not UTF-8.
pub const BLF0001: Code = Code::error("BLF0001");
/// A construct of the reference is not supported.
pub const BLF0002: Code = Code::error("BLF0002");
/// A command is not in the reference or in the list of known extensions.
pub const BLF0003: Code = Code::error("BLF0003");
/// A command line is not in its form.
pub const BLF0004: Code = Code::error("BLF0004");
/// A cover row is not in the form of its `.names`.
pub const BLF0005: Code = Code::error("BLF0005");
/// A cover has rows of both output values.
pub const BLF0006: Code = Code::error("BLF0006");
/// A signal is driven twice.
pub const BLF0007: Code = Code::error("BLF0007");
/// A `.latch` line is not valid.
pub const BLF0008: Code = Code::error("BLF0008");
/// The input ends inside a line continuation.
pub const BLF0009: Code = Code::error("BLF0009");
/// The input is too large to address.
pub const BLF0010: Code = Code::error("BLF0010");
/// A signal is read but nothing drives it.
pub const BLF0011: Code = Code::error("BLF0011");
/// A combinational cycle.
pub const BLF0012: Code = Code::error("BLF0012");
/// The model has a latch and cannot become a combinational AIG.
pub const BLF0013: Code = Code::error("BLF0013");
/// A model line has content before `.model` or after the last `.end`.
pub const BLF0014: Code = Code::error("BLF0014");
/// A cover row is outside a `.names`.
pub const BLF0015: Code = Code::error("BLF0015");
/// A construct is ignored.
pub const BLF0101: Code = Code::note("BLF0101");
/// The file has more models than the first.
pub const BLF0102: Code = Code::note("BLF0102");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BLF0001,
        summary: "input is not UTF-8",
        explanation: "A line of the file is not valid UTF-8, so the names in it cannot be read. Severity: error.",
    },
    CodeInfo {
        code: BLF0002,
        summary: "construct not supported",
        explanation: "The file uses `.subckt`, `.gate`, `.mlatch` or `.search`, which the reader does not read. A combinational circuit has none of them. The message names the construct. Severity: error.",
    },
    CodeInfo {
        code: BLF0003,
        summary: "unknown command",
        explanation: "A line starts with a `.` word that is neither a command of the Berkeley reference nor an extension that the construct table lists. The message names the word. Severity: error.",
    },
    CodeInfo {
        code: BLF0004,
        summary: "command line not valid",
        explanation: "A command has too few words, a word it must not have, or `.names` has no output. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: BLF0005,
        summary: "cover row not valid",
        explanation: "A row of a `.names` cover has a input plane that is not as wide as the number of inputs or has a character other than `0`, `1` and `-`, or an output plane that is not `0` or `1`. Severity: error.",
    },
    CodeInfo {
        code: BLF0006,
        summary: "cover mixes on-set and off-set",
        explanation: "The rows of one cover have the output `1` and the output `0`. The reference gives the on-set with `1` and the off-set with `0`, and a cover has one of them. Severity: error.",
    },
    CodeInfo {
        code: BLF0007,
        summary: "signal driven twice",
        explanation: "A signal is the output of two `.names` or `.latch` lines, or an input of the model and the output of one. A net has one driver. Severity: error.",
    },
    CodeInfo {
        code: BLF0008,
        summary: "latch line not valid",
        explanation: "A `.latch` has the wrong number of words, a type other than `fe`, `re`, `ah`, `al` or `as`, or an initial value other than `0`, `1`, `2` or `3`. Severity: error.",
    },
    CodeInfo {
        code: BLF0009,
        summary: "input ends in a continuation",
        explanation: "The last line of the file ends in a backslash, so a line is missing. Severity: error.",
    },
    CodeInfo {
        code: BLF0010,
        summary: "input too large",
        explanation: "The input has more bytes than a span can address (more than 2^32 - 1). Severity: error.",
    },
    CodeInfo {
        code: BLF0011,
        summary: "signal has no driver",
        explanation: "A signal is read by a `.names` or is an output of the model, and no input, `.names` or `.latch` drives it. Severity: error.",
    },
    CodeInfo {
        code: BLF0012,
        summary: "combinational cycle",
        explanation: "The `.names` of the model read each other in a cycle that no latch cuts. Severity: error.",
    },
    CodeInfo {
        code: BLF0013,
        summary: "model has a latch",
        explanation: "The conversion to a combinational AIG found a `.latch`. Severity: error.",
    },
    CodeInfo {
        code: BLF0014,
        summary: "content outside a model",
        explanation: "A command that belongs in a model comes after `.end` and before the next `.model`. Severity: error.",
    },
    CodeInfo {
        code: BLF0015,
        summary: "cover row outside a names",
        explanation: "A line that does not start with a `.` comes where no `.names` is open. Severity: error.",
    },
    CodeInfo {
        code: BLF0101,
        summary: "construct ignored",
        explanation: "The file has a timing, clock, finite state machine, external don't care or producer extension construct that does not change the logic of the model. The reader skips it and says how many times it did. Severity: note.",
    },
    CodeInfo {
        code: BLF0102,
        summary: "models after the first ignored",
        explanation: "The file has more than one `.model`. The reference returns the first model, and the others can only be used by `.subckt`, which is not supported, so they are skipped. Severity: note.",
    },
];
