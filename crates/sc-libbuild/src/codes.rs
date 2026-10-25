//! Diagnostic codes of the lib build.

use sc_api::diag::{Code, Severity};

/// A unit is missing or not supported.
pub const LB0001: Code = Code::new("LB0001");
/// A length (a LEF or Bookshelf coordinate) is not a whole number of DBU.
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
/// A delay fit is degenerate: one distinct sampled load (slope 0), or a singular least squares
/// problem (no fit).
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
/// An enumerated value is unknown: a LEF `CLASS`, layer `TYPE`, `DIRECTION` or `USE`, or a
/// Liberty pin `direction` or `timing_sense`.
pub const LB0016: Code = Code::new("LB0016");
/// A `timing_type` is not a Liberty timing type.
pub const LB0017: Code = Code::new("LB0017");
/// A required value is missing.
pub const LB0018: Code = Code::new("LB0018");
/// A value is missing and an assumed value is used; the message names it.
pub const LB0019: Code = Code::new("LB0019");
/// A value is missing and the format reference publishes a default that is used; the message
/// names the value and the reference page (note, folded per value).
pub const LB0020: Code = Code::new("LB0020");
/// A timing group has a valid Liberty `timing_type` that the compiled library does not
/// store; the group is skipped (folded per type).
pub const LB0021: Code = Code::new("LB0021");
/// A function uses a variable that is neither an input or inout pin nor a state name.
pub const LB0022: Code = Code::new("LB0022");
/// A table names a template that does not exist.
pub const LB0023: Code = Code::new("LB0023");
/// A table template has a number of variables that is not supported.
pub const LB0024: Code = Code::new("LB0024");
/// A timing arc names a pin (`related_pin` or the pin holding the group) that is not a pin of
/// the macro.
pub const LB0025: Code = Code::new("LB0025");
/// A timing group repeats a table kind.
pub const LB0026: Code = Code::new("LB0026");
/// An arc has no fitted delay model; the message names the reason (note, folded per reason).
pub const LB0027: Code = Code::new("LB0027");
/// A Liberty cell gets no cell family; the message names the reason and the first cell (note,
/// folded per reason).
pub const LB0028: Code = Code::new("LB0028");
/// A count exceeds a format limit.
pub const LB0029: Code = Code::new("LB0029");
/// A value is outside its allowed range.
pub const LB0030: Code = Code::new("LB0030");
/// The smallest inverter is missing or has no usable transition tables, so the reference slew
/// is the median input-slew axis value (warning).
pub const LB0031: Code = Code::new("LB0031");
/// The reference slew cannot be found: the FO4 iteration does not converge, no delay table has
/// a slew axis for the fallback, or the slew found is not a finite positive number.
pub const LB0032: Code = Code::new("LB0032");
/// A delay fit would fall with slew inside the table range, so the arc is refitted without the
/// log term; the message names the first such arc (note, folded).
pub const LB0033: Code = Code::new("LB0033");
/// A final delay fit has a negative slope in gain, or in slew without a log term; the fit is
/// kept and the message names the first such arc (warning, folded per kind).
pub const LB0034: Code = Code::new("LB0034");
/// An arc edge has no output slew fit; the message names the reason (note, folded per reason).
pub const LB0035: Code = Code::new("LB0035");
/// A delay fit has no slew terms, or no log term, because its samples hold too few distinct
/// slews; a table without a slew axis has one (note, folded).
pub const LB0036: Code = Code::new("LB0036");
/// A value is valid but has no exact counterpart in the compiled library, so the closest one
/// is used; the message names both (note, folded per value). Examples are a LEF macro
/// `CLASS BLOCK BLACKBOX` stored as a block and a pin `DIRECTION FEEDTHRU` stored as inout.
pub const LB0037: Code = Code::new("LB0037");
/// The LEF `DIRECTION` and the Liberty `direction` of a pin disagree; the message names both
/// values. Liberty wins, because it drives timing (warning).
pub const LB0038: Code = Code::new("LB0038");
/// A value is missing and is derived from other values; the message names them (note, folded
/// per value). Example: a Liberty pin `capacitance` taken as the larger of `rise_capacitance`
/// and `fall_capacitance`.
pub const LB0039: Code = Code::new("LB0039");

/// The severity of a lib build code.
///
/// # Panics
///
/// Panics for a code that is not a lib build code.
#[must_use]
pub fn severity(code: &Code) -> Severity {
    match code.as_str() {
        "LB0008" | "LB0009" | "LB0010" | "LB0011" | "LB0019" | "LB0021" | "LB0031" | "LB0034"
        | "LB0038" => Severity::Warning,
        "LB0012" | "LB0020" | "LB0027" | "LB0028" | "LB0033" | "LB0035" | "LB0036" | "LB0037"
        | "LB0039" => Severity::Note,
        "LB0001" | "LB0002" | "LB0003" | "LB0004" | "LB0005" | "LB0006" | "LB0007" | "LB0013"
        | "LB0014" | "LB0015" | "LB0016" | "LB0017" | "LB0018" | "LB0022" | "LB0023" | "LB0024"
        | "LB0025" | "LB0026" | "LB0029" | "LB0030" | "LB0032" => Severity::Error,
        other => panic!("{other} is not a lib build code"),
    }
}
