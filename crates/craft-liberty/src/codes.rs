//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// Liberty syntax error.
pub const LIB0001: Code = Code::error("LIB0001");
/// Liberty groups nested deeper than [`craft_format::MAX_DEPTH`].
pub const LIB0002: Code = Code::error("LIB0002");
/// A Liberty number that is not finite.
pub const LIB0003: Code = Code::error("LIB0003");
/// A Liberty construct the reader rejects (error).
pub const LIB0004: Code = Code::error("LIB0004");
/// A Liberty construct the reader ignores (note, folded per construct).
pub const LIB0005: Code = Code::note("LIB0005");
/// A Liberty construct that is not in the published reference (warning, folded per construct).
pub const LIB0006: Code = Code::warning("LIB0006");
/// A Liberty value of the wrong type or arity.
pub const LIB0007: Code = Code::error("LIB0007");
/// A bad Liberty function expression.
pub const LIB0008: Code = Code::error("LIB0008");
/// A Liberty table whose `values` count is not the product of its local index lengths.
pub const LIB0009: Code = Code::error("LIB0009");
/// A physical library group (`phys_library`) where a `library` group is expected (error).
pub const LIB0010: Code = Code::error("LIB0010");
/// A Liberty library without `delay_model`: the published default `table_lookup` applies (note).
pub const LIB0011: Code = Code::note("LIB0011");
/// A Liberty `delay_model` other than `table_lookup` (error).
pub const LIB0012: Code = Code::error("LIB0012");
/// The `fanout_length` fanouts of a Liberty `wire_load` group do not increase (error).
pub const LIB0013: Code = Code::error("LIB0013");
/// A Liberty `default_wire_load_mode` that is not `top`, `segmented` or `enclosed` (error).
pub const LIB0014: Code = Code::error("LIB0014");
/// A Liberty `leakage_power` group without a `value` (error).
pub const LIB0015: Code = Code::error("LIB0015");
/// A Liberty `internal_power` group that gives the same power table twice (error).
pub const LIB0016: Code = Code::error("LIB0016");
/// A Liberty `signal_type` value that is not in the published reference (error).
pub const LIB0017: Code = Code::error("LIB0017");
/// A Liberty group that lacks an attribute or a group the reference requires (error).
pub const LIB0018: Code = Code::error("LIB0018");
/// An `include_file` whose file cannot be opened (error).
pub const LIB0019: Code = Code::error("LIB0019");
/// An `include_file` that includes a file it is already inside (error).
pub const LIB0020: Code = Code::error("LIB0020");
/// An `include_file` in a read that has no resolver (error).
pub const LIB0022: Code = Code::error("LIB0022");
/// A read that opens more files through `include_file` than the cap (error).
pub const LIB0023: Code = Code::error("LIB0023");
/// An `ocv_table_template` whose `variable_2` equals its `variable_1` (error).
pub const LIB0024: Code = Code::error("LIB0024");
/// A read whose included text is over the cap in bytes (error).
pub const LIB0025: Code = Code::error("LIB0025");
/// An `include_file` inside an included file (error).
pub const LIB0026: Code = Code::error("LIB0026");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: LIB0001,
        summary: "Liberty syntax error",
        explanation: "The Liberty text breaks the syntax: an unclosed string, comment or \
                      group, or a missing `;`, `)` or `}`. The location is the byte range of \
                      the problem. Severity: error.",
    },
    CodeInfo {
        code: LIB0002,
        summary: "Liberty groups nested too deep",
        explanation: "Groups are nested deeper than the scanner accepts (`MAX_DEPTH`). \
                      Real libraries stay far below the limit. Severity: error.",
    },
    CodeInfo {
        code: LIB0003,
        summary: "Liberty number not finite",
        explanation: "A number in the Liberty file is too large for an `f64`, such as `1e999`, so \
                      it is not finite. Severity: error.",
    },
    CodeInfo {
        code: LIB0004,
        summary: "Liberty construct not supported",
        explanation: "The Liberty file uses a construct of the published reference that the \
                      reader cannot represent without losing meaning. The message names the \
                      construct and says why. Severity: error.",
    },
    CodeInfo {
        code: LIB0005,
        summary: "Liberty construct ignored",
        explanation: "The Liberty file uses a construct of the published reference that the reader \
                      skips because the compiled library does not store it. The note says what is \
                      lost. One note per construct and context, with a count. The reader coverage \
                      page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: LIB0006,
        summary: "unknown Liberty construct",
        explanation: "The Liberty file uses a name that is not in the published reference \
                      inventory. The reader skips it. One warning per construct and context, with \
                      a count. Check the spelling. Severity: warning.",
    },
    CodeInfo {
        code: LIB0007,
        summary: "Liberty value of the wrong type or arity",
        explanation: "A Liberty attribute has a value of the wrong type, or a group has the \
                      wrong number of arguments. The message names the statement. Severity: \
                      error.",
    },
    CodeInfo {
        code: LIB0008,
        summary: "bad Liberty function expression",
        explanation: "A `function`, `three_state`, `clear` or similar expression cannot be \
                      parsed. The message gives the expression and the reason. Severity: \
                      error.",
    },
    CodeInfo {
        code: LIB0009,
        summary: "Liberty table values do not match its indexes",
        explanation: "The number of `values` in a table is not the product of its own index \
                      lengths. A table with indexes from its template is checked later, by the lib \
                      build. Severity: error.",
    },
    CodeInfo {
        code: LIB0010,
        summary: "Liberty physical library not supported",
        explanation: "The file starts with a physical library group, `phys_library` or \
                      `physical_library`, which holds layers, vias, design rules and macros \
                      instead of cells. The reader reads `library` groups only and rejects the \
                      file. Severity: error.",
    },
    CodeInfo {
        code: LIB0011,
        summary: "Liberty library without delay_model",
        explanation: "The `library` group has no `delay_model` attribute. The Liberty \
                      Reference Manual (R-2020.09, p24) gives `table_lookup` as the default, \
                      and the reader applies it. One note per library. Severity: note.",
    },
    CodeInfo {
        code: LIB0012,
        summary: "Liberty delay model is not table lookup",
        explanation: "The `delay_model` attribute names a model other than `table_lookup`, \
                      such as `generic_cmos`, `cmos2`, `piecewise_cmos`, `dcm` or `polynomial` (the list of \
                      User Guide Volume 1 R-2020.09, p27, Example 1). The \
                      delay data of these models (coefficients, intrinsic delays and \
                      resistances) has no representation in the compiled library, so the \
                      reader rejects the library instead of dropping it. Severity: error.",
    },
    CodeInfo {
        code: LIB0013,
        summary: "Liberty wire load fanouts are out of order",
        explanation: "The `fanout_length` statements of a `wire_load` group do not have strictly \
                      increasing fanouts: a fanout equals or is below the one before it. The \
                      table is read by fanout, with the `slope` beyond the last one, so an \
                      unordered table has no meaning. The lengths may fall as the fanout grows; \
                      only the fanouts must increase. The message names the group, the fanout \
                      and the one before it. Severity: error.",
    },
    CodeInfo {
        code: LIB0014,
        summary: "Liberty default_wire_load_mode is not a published value",
        explanation: "The `default_wire_load_mode` attribute has a value other than `top`, \
                      `segmented` or `enclosed`, the three values of the Liberty Reference \
                      Manual (R-2020.09, p17). The mode says how a wire load model is chosen \
                      for the nets of a hierarchy, so an unknown value has no meaning. The \
                      message names the value. Severity: error.",
    },
    CodeInfo {
        code: LIB0015,
        summary: "Liberty leakage_power group without a value",
        explanation: "A `leakage_power` group of a cell has no `value` attribute. The group \
                      gives the leakage while its `when` condition holds, so without the value \
                      it says nothing, and the reader does not invent one. Severity: error.",
    },
    CodeInfo {
        code: LIB0016,
        summary: "Liberty internal_power table given twice",
        explanation: "An `internal_power` group has two `rise_power`, two `fall_power` or two \
                      `power` tables. The group holds one table of each kind, and the reader \
                      does not choose between two. The message names the table. Severity: \
                      error.",
    },
    CodeInfo {
        code: LIB0017,
        summary: "Liberty signal_type value not in the reference",
        explanation: "The `signal_type` attribute of a pin has a word that is not one of the \
                      values the Liberty Reference Manual lists (R-2020.09, p274): \
                      `test_scan_in`, `test_scan_in_inverted`, `test_scan_out`, \
                      `test_scan_out_inverted`, `test_scan_enable`, \
                      `test_scan_enable_inverted`, `test_scan_clock`, `test_scan_clock_a`, \
                      `test_scan_clock_b` and `test_clock`. The role of the pin decides how a \
                      scan chain goes through the cell, so the reader does not guess one. The \
                      message names the word. Severity: error.",
    },
    CodeInfo {
        code: LIB0018,
        summary: "Liberty group without a part the reference requires",
        explanation: "An `ocv_table_template` group has no `variable_1`, an `ocv_derate` \
                      group has no `ocv_derate_factors` group, or an `ocv_derate_factors` \
                      group lacks `rf_type`, `derate_type` or `path_type` (Liberty User \
                      Guide Volume 1, R-2020.09, p697 and p698). The reference gives these \
                      no defaults, so the reader does not choose a value. The message names \
                      the group and the missing part. Severity: error.",
    },
    CodeInfo {
        code: LIB0019,
        summary: "Liberty include file cannot be opened",
        explanation: "An `include_file` statement names a file the resolver of the caller \
                      cannot open: it does not exist, cannot be read, is not text, or its \
                      name is refused (the reference gives only a file name, no path, \
                      Liberty User Guide Volume 1, R-2020.09, p31). The message names the \
                      file, the including file and the reason. Severity: error.",
    },
    CodeInfo {
        code: LIB0020,
        summary: "Liberty include cycle",
        explanation: "An `include_file` statement names a file that is already being read \
                      because it is the main file: the main file includes itself. The \
                      message names the chain of files. Severity: error.",
    },
    CodeInfo {
        code: LIB0022,
        summary: "Liberty include without a resolver",
        explanation: "The file has an `include_file` statement and the read was started \
                      without a resolver (`read`, not `read_with`), so the reader cannot \
                      get the file; it opens no file by itself. The message names the file \
                      of the statement. Severity: error.",
    },
    CodeInfo {
        code: LIB0023,
        summary: "Liberty read opens too many include files",
        explanation: "The `include_file` statements of one read open more files than the cap \
                      (`MAX_INCLUDES`, 4096 files, counting a file once for each statement \
                      that includes it). The cap stops a few files that include each other \
                      many times from growing without bound. The message names the file of \
                      the statement that is refused. Severity: error.",
    },
    CodeInfo {
        code: LIB0024,
        summary: "Liberty OCV table template with one variable twice",
        explanation: "An `ocv_table_template` group gives the same word (`path_depth` or \
                      `path_distance`) as `variable_1` and as `variable_2` (Liberty User \
                      Guide Volume 1, R-2020.09, p697). The two axes of the table would \
                      then vary the same quantity, so the reader rejects the template and \
                      does not drop an axis. The message names the template and the word. \
                      Severity: error.",
    },
    CodeInfo {
        code: LIB0025,
        summary: "Liberty read takes too many bytes of included text",
        explanation: "The `include_file` statements of one read take more bytes of included \
                      text than the cap (`MAX_INCLUDE_BYTES`, 256 MiB, counting a file once \
                      for each statement that includes it), or the main file and the \
                      included text together do not fit in the `u32` offsets of the model. \
                      The cap stops a large file that is included again and again from \
                      growing the read without bound. The message names the file of the \
                      statement that is refused, the included file and its size. Severity: \
                      error.",
    },
    CodeInfo {
        code: LIB0026,
        summary: "Liberty include inside an included file",
        explanation: "An included file has an `include_file` statement. The reference does \
                      not allow it: the files you include cannot also contain `include_file` \
                      statements (Liberty User Guide Volume 1, R-2020.09, p31). The reader \
                      opens no file for it. The message names the file of the statement, the \
                      file it names and the file that includes the first one. Severity: \
                      error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn liberty_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("LIB"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 25);
    }
}
