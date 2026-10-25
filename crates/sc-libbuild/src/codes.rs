//! Diagnostic codes of the lib build.

use sc_api::diag::{Code, Severity};

/// A unit is missing or not supported.
pub const LB0001: Code = Code::new("LB0001");
/// A LEF coordinate is not a whole number of DBU.
pub const LB0002: Code = Code::new("LB0002");
/// A Liberty cell has no LEF macro.
pub const LB0003: Code = Code::new("LB0003");
/// A signal pin is present in only one of Liberty and LEF.
pub const LB0004: Code = Code::new("LB0004");
/// A cell or macro name appears twice.
pub const LB0005: Code = Code::new("LB0005");
/// The tech LEF has no `DATABASE MICRONS`, or a cell LEF value does not divide it.
pub const LB0006: Code = Code::new("LB0006");
/// A value is not finite.
pub const LB0007: Code = Code::new("LB0007");
/// A cell has no logic function (statetable).
pub const LB0008: Code = Code::new("LB0008");
/// A delay fit is degenerate.
pub const LB0009: Code = Code::new("LB0009");
/// A pin has zero input capacitance.
pub const LB0010: Code = Code::new("LB0010");
/// A routing layer has no resistance or capacitance.
pub const LB0011: Code = Code::new("LB0011");
/// Macros exist in LEF only (fill and tap cells).
pub const LB0012: Code = Code::new("LB0012");
/// A layer or site name is unknown.
pub const LB0013: Code = Code::new("LB0013");
/// The Bookshelf scale is below 2.
pub const LB0014: Code = Code::new("LB0014");
/// A table is malformed: its `values` count does not match its index lengths, or an index is
/// not strictly increasing.
pub const LB0015: Code = Code::new("LB0015");
/// A macro `CLASS` (or layer `TYPE`) is unknown.
pub const LB0016: Code = Code::new("LB0016");
/// A `timing_type` is unknown.
pub const LB0017: Code = Code::new("LB0017");
/// A required value is missing.
pub const LB0018: Code = Code::new("LB0018");
/// A value is missing and an assumed value is used; the message names it.
pub const LB0019: Code = Code::new("LB0019");
/// A value is missing and a default is used; the message names it (note).
pub const LB0020: Code = Code::new("LB0020");
/// A scalar table (no axes) is not stored.
pub const LB0021: Code = Code::new("LB0021");

/// The severity of a lib build code.
///
/// # Panics
///
/// Panics for a code that is not a lib build code.
#[must_use]
pub fn severity(code: &Code) -> Severity {
    match code.as_str() {
        "LB0008" | "LB0009" | "LB0010" | "LB0011" | "LB0019" | "LB0021" => Severity::Warning,
        "LB0012" | "LB0020" => Severity::Note,
        "LB0001" | "LB0002" | "LB0003" | "LB0004" | "LB0005" | "LB0006" | "LB0007" | "LB0013"
        | "LB0014" | "LB0015" | "LB0016" | "LB0017" | "LB0018" => Severity::Error,
        other => panic!("{other} is not a lib build code"),
    }
}
