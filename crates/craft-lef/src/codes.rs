//! Diagnostic codes of the LEF reader (`LEF0001` to `LEF0017`).

use craft_api::diag::{Code, CodeInfo};

/// LEF syntax error, including a block opener in the wrong context.
pub const LEF0001: Code = Code::error("LEF0001");
/// A LEF construct the reader rejects (error).
pub const LEF0002: Code = Code::error("LEF0002");
/// A LEF construct the reader ignores (note, folded per construct).
pub const LEF0003: Code = Code::note("LEF0003");
/// A LEF construct that is not in the published reference (warning, folded per construct).
pub const LEF0004: Code = Code::warning("LEF0004");
/// A LEF value of the wrong type or arity.
pub const LEF0005: Code = Code::error("LEF0005");
/// A LEF `UNITS` factor that is not a positive number.
pub const LEF0006: Code = Code::error("LEF0006");
/// A LEF construct that the declared `VERSION` does not define (warning, folded per construct).
pub const LEF0007: Code = Code::warning("LEF0007");
/// A LEF file without `VERSION` uses constructs that only some versions define (note, once).
pub const LEF0008: Code = Code::note("LEF0008");
/// A LEF file with an unchecked `VERSION` uses constructs that only some versions define (note,
/// once).
pub const LEF0009: Code = Code::note("LEF0009");
/// A rule on a pin port layer that LEF 6.0 ignores (note, folded per construct).
pub const LEF0010: Code = Code::note("LEF0010");
/// A LEF antenna rule before any `ANTENNAMODEL` of its layer (note, folded per construct).
pub const LEF0011: Code = Code::note("LEF0011");
/// A LEF pin antenna statement before any `ANTENNAMODEL` of its pin (note, folded per construct).
pub const LEF0012: Code = Code::note("LEF0012");
/// A `PWL` antenna table whose diffusion areas do not strictly ascend.
pub const LEF0013: Code = Code::error("LEF0013");
/// A LEF `UNITS` `TIME` or `RESISTANCE` factor other than 1, which the reference ignores (note,
/// folded per unit).
pub const LEF0014: Code = Code::note("LEF0014");
/// A LEF rule clause that takes the default value of the reference (note, folded per construct).
pub const LEF0015: Code = Code::note("LEF0015");
/// A LEF `UNITS` `CAPACITANCE` factor other than 1, which the reader does not apply (warning).
pub const LEF0016: Code = Code::warning("LEF0016");
/// A spacing table whose spacings break the order of the reference (warning, folded).
pub const LEF0017: Code = Code::warning("LEF0017");

/// Every code of this crate, in code order.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: LEF0001,
        summary: "LEF syntax error",
        explanation: "The LEF text breaks the syntax: an unclosed string, a missing `;`, a \
                      block opener in the wrong context or an `END` that does not match. The \
                      location is the byte range of the problem. Severity: error.",
    },
    CodeInfo {
        code: LEF0002,
        summary: "LEF construct not supported",
        explanation: "The LEF file uses a construct of the published reference that the reader \
                      cannot represent without losing meaning, such as a `PATH` or an iterated \
                      shape. The message names the construct and its context. Rewrite the shape \
                      with rectangles. Severity: error.",
    },
    CodeInfo {
        code: LEF0003,
        summary: "LEF construct ignored",
        explanation: "The LEF file uses a construct of the published reference that the reader \
                      skips because the compiled library does not store it. The note says what is \
                      lost. One note per construct and context, with a count. The reader coverage \
                      page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: LEF0004,
        summary: "unknown LEF construct",
        explanation: "The LEF file uses a keyword that is in none of the supported LEF versions \
                      (5.7, 5.8 and 6.0). The reader skips it. One warning per construct and \
                      context, with a count. Check the spelling. Severity: warning.",
    },
    CodeInfo {
        code: LEF0005,
        summary: "LEF value of the wrong type or arity",
        explanation: "A LEF statement has a value that is not a number where a number is \
                      required, or has too few or too many values. The message names the \
                      statement. Severity: error.",
    },
    CodeInfo {
        code: LEF0006,
        summary: "LEF UNITS factor is not a positive number",
        explanation: "A `UNITS` statement in the LEF file gives a factor that is zero, \
                      negative or not finite. Severity: error.",
    },
    CodeInfo {
        code: LEF0007,
        summary: "LEF construct not defined for the declared version",
        explanation: "The LEF file declares a `VERSION` and uses a construct that this \
                      version does not define: one that a later version adds, or one that \
                      6.0 removes. The What's New documents of 5.8 and 6.0 list these \
                      changes. The reader reads or skips the construct as usual. One warning \
                      per construct and context, with a count. Severity: warning.",
    },
    CodeInfo {
        code: LEF0008,
        summary: "LEF file without VERSION",
        explanation: "The LEF file has no `VERSION` statement and uses constructs that only \
                      some versions define. The published reference gives no default \
                      version, so the reader checks none of them against a version. One note \
                      per file, with the count of such constructs. Severity: note.",
    },
    CodeInfo {
        code: LEF0009,
        summary: "LEF version not checked",
        explanation: "The `VERSION` statement names a version other than 5.7, 5.8 and 6.0, and \
                      the file uses constructs that only some versions define. The reader \
                      checks none of them against a version. One note per file, with the \
                      count of such constructs. Severity: note.",
    },
    CodeInfo {
        code: LEF0010,
        summary: "LEF 6.0 pin port rule ignored",
        explanation: "A LEF 6.0 file gives `SPACING` or `DESIGNRULEWIDTH` on a `LAYER` of a pin \
                      `PORT`. LEF 6.0 defines these rules for obstruction shapes only and \
                      ignores them on pin shapes, so the reader skips them. In a file of an \
                      earlier version, or without a version, the rule is an error \
                      (`LEF0002`). One note per construct, with a count. Severity: note.",
    },
    CodeInfo {
        code: LEF0011,
        summary: "LEF antenna rule takes the default oxide model",
        explanation: "A layer gives an antenna statement such as `ANTENNADIFFAREARATIO` before \
                      any `ANTENNAMODEL` statement of the layer. The LEF/DEF 6.0 reference \
                      (p340) gives `OXIDE1` as the default model of a new `LAYER` statement, \
                      and the reader stores the rule for `OXIDE1`. One note per construct, \
                      with a count. Severity: note.",
    },
    CodeInfo {
        code: LEF0012,
        summary: "LEF pin antenna statement takes the default oxide model",
        explanation: "A pin gives `ANTENNAGATEAREA` or an `ANTENNAMAX*CAR` statement before any \
                      `ANTENNAMODEL` statement of the pin. The LEF/DEF 6.0 reference (p66) \
                      gives `OXIDE1` as the default model of a new `PIN` statement, and the \
                      reader stores the value for `OXIDE1`. One note per construct, with a \
                      count. Severity: note.",
    },
    CodeInfo {
        code: LEF0013,
        summary: "LEF antenna PWL table not ascending",
        explanation: "A `PWL` antenna ratio or reduction table has a diffusion area that is not larger than the one before it. The LEF/DEF 6.0 reference requires the points in ascending order of the diffusion area; a repeated or falling value would make a limit undefined. The message names the statement. Severity: error.",
    },
    CodeInfo {
        code: LEF0014,
        summary: "LEF UNITS time or resistance factor other than 1 ignored",
        explanation: "A `UNITS` statement gives a `TIME` or `RESISTANCE` factor other than 1. \
                      The LEF/DEF references (6.0 and 5.8, November 2024, Units) fix these \
                      units and say that other factor values are ignored. The reader does the \
                      same: the values of the file are read as nanoseconds and ohms. One note \
                      per unit, with a count. Severity: note.",
    },
    CodeInfo {
        code: LEF0015,
        summary: "LEF rule clause takes the default of the reference",
        explanation: "A clause of a `LEF58_*` rule names the default of the reference instead of \
                      a value, such as `PRL USEDEFAULT` in a cut spacing table. The reader \
                      stores the value that the reference gives for the default and the note \
                      names it. One note per construct, with a count. Severity: note.",
    },
    CodeInfo {
        code: LEF0016,
        summary: "LEF UNITS capacitance factor other than 1 not applied",
        explanation: "A `UNITS` statement gives a `CAPACITANCE PICOFARADS` factor other than 1. \
                      The LEF/DEF references (6.0 and 5.8, November 2024, Units) except the \
                      capacitance from the units that are fixed, say that one LEF capacitance \
                      unit is 1 picofarad, and give no rule that scales a value by the factor: \
                      their Convert Factors section covers only the database unit. The reader \
                      does not apply the factor and reads the capacitances of the file as \
                      picofarads. If the file means another unit, the layer capacitances of \
                      the library are off by the factor: check them against the source of the \
                      file, or give the wire capacitance with the `layer_rc` parameter of \
                      `lib.build`. Severity: warning.",
    },
    CodeInfo {
        code: LEF0017,
        summary: "LEF spacing table with decreasing spacings",
        explanation: "The spacings of a `LEF58_SPACINGTABLE` `TWOWIDTHS` table decrease along a \
                      row or down a column. The LEF/DEF references (6.0 and 5.8, Two-Width \
                      Spacing Tables) ask for spacings that are the same or increasing from left \
                      to right and from top to bottom. The lookup they define takes the last row \
                      and the last column whose width and run length are exceeded, which does not \
                      need that order, so the reader keeps the table as it is written and the \
                      rule checker reads it so. A tool that relies on the order may read \
                      another spacing. One warning per form, with a count. Severity: warning.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn lef_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("LEF"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 17);
    }
}
