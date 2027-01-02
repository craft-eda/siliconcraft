//! The diagnostic codes of the `OpenRCX` rules reader (`RCX01xx`).

use craft_api::diag::{Code, CodeInfo};

/// The rules text is not valid UTF-8.
pub const RCX0101: Code = Code::error("RCX0101");
/// A keyword that is in no construct table row.
pub const RCX0102: Code = Code::error("RCX0102");
/// A token that is missing, is not a number, or is not what the line allows.
pub const RCX0103: Code = Code::error("RCX0103");
/// A construct at a place where its section is not open.
pub const RCX0104: Code = Code::error("RCX0104");
/// A construct the reader does not support.
pub const RCX0105: Code = Code::error("RCX0105");
/// A metal or layer number outside 1 to 255 (0 only as the layer below).
pub const RCX0106: Code = Code::error("RCX0106");
/// A `DIST` block that is not closed.
pub const RCX0107: Code = Code::error("RCX0107");
/// Rows of a table whose spacing decreases.
pub const RCX0108: Code = Code::error("RCX0108");
/// The reader stopped after too many errors.
pub const RCX0109: Code = Code::error("RCX0109");
/// `LayerCount` is missing or given twice.
pub const RCX0110: Code = Code::error("RCX0110");
/// A construct skipped because the reader ignores it.
pub const RCX0120: Code = Code::note("RCX0120");
/// A table with no rows, or a section with no widths.
pub const RCX0121: Code = Code::note("RCX0121");
/// The tables of a density model other than 0 are skipped.
pub const RCX0122: Code = Code::note("RCX0122");

/// A table with the metal, context and width of an earlier table.
pub const RCX0123: Code = Code::note("RCX0123");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: RCX0101,
        summary: "rules text is not UTF-8",
        explanation: "The rules reader reads text. The message gives the line of the first \
                      byte that is not valid UTF-8. Convert the file or fix the tool that \
                      wrote it. Severity: error.",
    },
    CodeInfo {
        code: RCX0102,
        summary: "unknown keyword in rules file",
        explanation: "The first word of a line is in no row of the construct table of the \
                      reader, so the reader cannot tell what the line means. OpenRCX skips \
                      such lines; this reader does not, because a skipped table would be a \
                      silent gap. Severity: error.",
    },
    CodeInfo {
        code: RCX0103,
        summary: "token not valid in rules file",
        explanation: "A token that must be a finite number or an integer is neither, a line \
                      has too few or too many tokens, or a word is not the one the format \
                      has at that place (for example the value of `DIAGMODEL`). The message \
                      names what was expected. Severity: error.",
    },
    CodeInfo {
        code: RCX0104,
        summary: "rules construct out of place",
        explanation: "A `WIDTH` line, a `DIST` block or a sub-table header comes without the \
                      `Metal` section header it belongs to, a section header comes before \
                      `LayerCount`, or an `END` line closes nothing. Severity: error.",
    },
    CodeInfo {
        code: RCX0105,
        summary: "rules construct not supported",
        explanation: "The construct is a form of the rules format that the reader does not \
                      read, such as `DIAGMODEL TRUE` with `DIAG_WIDTH` and `DIAG_DIST` \
                      tables, `OUREVERSEORDER`, `rcStats` or `Layer`. Reading it as another \
                      form would give wrong numbers. Severity: error.",
    },
    CodeInfo {
        code: RCX0106,
        summary: "metal number out of range",
        explanation: "A metal or layer number in a `Metal` header, or the layer count, is \
                      not an integer from 1 to 255. A layer number of the layer below may \
                      be 0, which is the substrate. Severity: error.",
    },
    CodeInfo {
        code: RCX0107,
        summary: "DIST block not closed",
        explanation: "A `DIST` block has no `END DIST` before the next `Metal` header or \
                      before the end of the file. The file may be cut off. The message \
                      gives the line where the block starts. Severity: error.",
    },
    CodeInfo {
        code: RCX0108,
        summary: "rows of a table not in order",
        explanation: "The spacing of a row is smaller than the spacing of the row before it \
                      in the same table. The lookup needs rows in increasing order of \
                      spacing, as OpenRCX does. Severity: error.",
    },
    CodeInfo {
        code: RCX0109,
        summary: "too many errors in rules file",
        explanation: "The reader stopped after the maximum number of errors. Fix the first \
                      errors and read again. Severity: error.",
    },
    CodeInfo {
        code: RCX0110,
        summary: "LayerCount missing or repeated",
        explanation: "The file has no `LayerCount` line before its first section, or has \
                      two. The reader has no default for the number of layers. \
                      Severity: error.",
    },
    CodeInfo {
        code: RCX0120,
        summary: "rules construct ignored",
        explanation: "The reader skips the construct, with its line and the number of \
                      times it occurs. Nothing in the tables depends on it. \
                      Severity: note.",
    },
    CodeInfo {
        code: RCX0121,
        summary: "empty rules table",
        explanation: "A section has no widths (`WIDTH Table 0 entries:`) or a `DIST` block \
                      has no rows. The message names the metal and the context. A lookup of \
                      that metal and context finds no row and gives none; the extractor \
                      then uses its own fallback. Severity: note.",
    },
    CodeInfo {
        code: RCX0122,
        summary: "density model skipped",
        explanation: "The file has tables for a density model other than 0. OpenRCX reads \
                      one model per corner and the extractor uses model 0 only, so the \
                      tables of the other models are checked and dropped. Severity: note.",
    },
    CodeInfo {
        code: RCX0123,
        summary: "rules table repeated",
        explanation: "A table has the same metal, context and width as an earlier one. The \
                      table is read, but the lookup uses the first. Severity: note.",
    },
];
