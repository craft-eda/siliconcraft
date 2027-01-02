//! The diagnostic codes of this crate. They are raised by the writer, which checks the whole
//! model before it writes a byte, or each cell before it writes it when it writes cell by cell.

use craft_api::diag::{Code, CodeInfo};

/// A value that is not a finite number.
pub const SDF0001: Code = Code::error("SDF0001");
/// A negative value where the grammar allows none.
pub const SDF0002: Code = Code::error("SDF0002");
/// A wrong number of values in a delay list or a check.
pub const SDF0003: Code = Code::error("SDF0003");
/// A timing check that does not fit its form.
pub const SDF0004: Code = Code::error("SDF0004");
/// Single values and triples in one file.
pub const SDF0005: Code = Code::error("SDF0005");
/// A name, condition or text the grammar cannot hold.
pub const SDF0006: Code = Code::error("SDF0006");
/// A triple or header value without a number.
pub const SDF0007: Code = Code::error("SDF0007");
/// A file without a cell.
pub const SDF0008: Code = Code::error("SDF0008");
/// The two limits of a SETUPHOLD or RECREM that add up to zero or less.
pub const SDF0009: Code = Code::error("SDF0009");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SDF0001,
        summary: "SDF value is not a finite number",
        explanation: "A delay, check limit, voltage or temperature in the SDF model is NaN or \
                      infinite. The grammar holds only real numbers, so nothing is written. The \
                      message names the cell and the construct. Severity: error.",
    },
    CodeInfo {
        code: SDF0002,
        summary: "SDF check limit is negative",
        explanation: "A SETUP, HOLD, RECOVERY, REMOVAL, WIDTH or PERIOD check has a negative \
                      limit. Only SETUPHOLD, RECREM and delay values may be negative, so the \
                      limit cannot be written. The message names the cell and the check. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDF0003,
        summary: "SDF value list has a wrong length",
        explanation: "A delay list does not have 1, 2, 3, 6 or 12 values, or a check does not \
                      have its number of limits: two for SETUPHOLD and RECREM, one for the \
                      others. The message names the cell and the construct. Severity: error.",
    },
    CodeInfo {
        code: SDF0004,
        summary: "SDF timing check does not fit its form",
        explanation: "A WIDTH or PERIOD check has a data port or the other checks have none, \
                      SCOND or CCOND is on a check other than SETUPHOLD and RECREM, or a check \
                      has both a condition on a port and SCOND or CCOND. The grammar allows no \
                      such check. The message names the cell and the check. Severity: error.",
    },
    CodeInfo {
        code: SDF0005,
        summary: "SDF file mixes single values and triples",
        explanation: "The model holds single numbers and min:typ:max triples in its delay and \
                      check values. One SDF file holds one of them. Give every value as a \
                      triple, or every value as a single number. Severity: error.",
    },
    CodeInfo {
        code: SDF0006,
        summary: "SDF name or condition cannot be written",
        explanation: "A name is empty or holds a character other than a letter, a digit, `_`, \
                      `$`, `.` and `/` that is not escaped with a backslash, or a bracket \
                      index that is not `[n]` or `[n:m]` at its end; a condition is empty, has \
                      white space at its ends, unbalanced parentheses or a control character; a \
                      check condition is not `node`, `~node`, `!node` or `node == constant`; or \
                      a quoted text holds a control character or ends in a backslash. A \
                      name is written as given, so the caller escapes it; a quoted text \
                      escapes only the double quote (3.2.6), so any other backslash in it \
                      stands for itself. The message names the text. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDF0007,
        summary: "SDF value without a number",
        explanation: "A triple has no number in any of its three places, or a voltage or \
                      temperature is empty. The grammar needs at least one number there; \
                      write an empty value for a delay that is not computed. Severity: error.",
    },
    CodeInfo {
        code: SDF0008,
        summary: "SDF file without a cell",
        explanation: "The model has no cell. An SDF file holds at least one cell, so nothing \
                      is written. Severity: error.",
    },
    CodeInfo {
        code: SDF0009,
        summary: "SDF check limits add up to zero or less",
        explanation: "The two limits of a SETUPHOLD or RECREM check add up to zero or less in \
                      one of the corners. The standard needs the sum to be greater than zero. \
                      The message names the check and the limits. Severity: error.",
    },
];
