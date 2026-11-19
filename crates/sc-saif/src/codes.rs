//! The diagnostic codes of the SAIF reader (`SAF01xx`).

use sc_api::diag::{Code, CodeInfo};

/// SAIF text is not UTF-8.
pub const SAF0101: Code = Code::error("SAF0101");
/// SAIF comment or string not closed.
pub const SAF0102: Code = Code::error("SAF0102");
/// SAIF token not allowed here.
pub const SAF0103: Code = Code::error("SAF0103");
/// SAIF text ends inside a construct.
pub const SAF0104: Code = Code::error("SAF0104");
/// SAIF header item missing.
pub const SAF0105: Code = Code::error("SAF0105");
/// SAIF header item twice.
pub const SAF0106: Code = Code::error("SAF0106");
/// SAIF number not valid.
pub const SAF0107: Code = Code::error("SAF0107");
/// SAIF keyword unknown.
pub const SAF0108: Code = Code::error("SAF0108");
/// SAIF keyword not allowed here.
pub const SAF0109: Code = Code::error("SAF0109");
/// SAIF divider not supported.
pub const SAF0110: Code = Code::error("SAF0110");
/// SAIF time scale not valid.
pub const SAF0111: Code = Code::error("SAF0111");
/// SAIF direction or version not valid.
pub const SAF0112: Code = Code::error("SAF0112");
/// SAIF attribute twice in one entry.
pub const SAF0113: Code = Code::error("SAF0113");
/// SAIF `COND_DEFAULT` not allowed.
pub const SAF0114: Code = Code::error("SAF0114");
/// SAIF nesting too deep.
pub const SAF0115: Code = Code::error("SAF0115");
/// SAIF reader stopped after too many errors.
pub const SAF0116: Code = Code::error("SAF0116");
/// SAIF escape without a character.
pub const SAF0117: Code = Code::error("SAF0117");
/// SAIF name twice in one instance.
pub const SAF0118: Code = Code::warning("SAF0118");
/// SAIF header item absent.
pub const SAF0119: Code = Code::note("SAF0119");
/// SAIF published default used.
pub const SAF0120: Code = Code::note("SAF0120");
/// SAIF version is not 2.0.
pub const SAF0121: Code = Code::note("SAF0121");
/// SAIF time scale written without a space.
pub const SAF0122: Code = Code::note("SAF0122");
/// SAIF IOPATH in the form of the annex example.
pub const SAF0123: Code = Code::note("SAF0123");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SAF0101,
        summary: "SAIF text is not UTF-8",
        explanation: "The SAIF reader reads text. The message gives the line of the first byte that is not valid UTF-8. Convert the file or fix the tool that wrote it. Severity: error.",
    },
    CodeInfo {
        code: SAF0102,
        summary: "SAIF comment or string not closed",
        explanation: "A `/*` comment has no `*/` before the end of the file, or a quoted string has no closing quote before the end of its line (I.2.3, I.2.5). The message gives the line where it starts. Close it. Severity: error.",
    },
    CodeInfo {
        code: SAF0103,
        summary: "SAIF token not allowed here",
        explanation: "A token that the grammar of the annex does not allow at this place: a parenthesis, string, operator or word where another is required, or text after the closing parenthesis of the file. The message gives the line, what was found and what the grammar allows. Severity: error.",
    },
    CodeInfo {
        code: SAF0104,
        summary: "SAIF text ends inside a construct",
        explanation: "The text ends before the parentheses of a construct are closed, so the file is truncated or a parenthesis is missing. The message gives the line of the end and the construct that is open. Severity: error.",
    },
    CodeInfo {
        code: SAF0105,
        summary: "SAIF header item missing",
        explanation: "A header item that the reader needs and that has no published default is missing: `SAIFVERSION` and `DIRECTION` (they give the kind of file) and, in a backward file, `DURATION` (the time that the counts refer to). Add it. Severity: error.",
    },
    CodeInfo {
        code: SAF0106,
        summary: "SAIF header item twice",
        explanation: "A header construct occurs twice. The reader does not choose between the values. Remove one. Severity: error.",
    },
    CodeInfo {
        code: SAF0107,
        summary: "SAIF number not valid",
        explanation: "A time or count that is not a non-negative decimal integer or real number in the form of I.2.4: it is negative, has a sign or a letter, or does not fit a finite double-precision number. The message gives the line and the text. Severity: error.",
    },
    CodeInfo {
        code: SAF0108,
        summary: "SAIF keyword unknown",
        explanation: "A word in the place of a keyword that is no keyword of the annex (Table I.1) or no keyword of that place. The reader skips the construct to its closing parenthesis and goes on to find more errors. Escape the first character of an identifier that looks like a keyword. Severity: error.",
    },
    CodeInfo {
        code: SAF0109,
        summary: "SAIF keyword not allowed here",
        explanation: "A keyword of the annex at a place where the grammar of this kind of file does not allow it: a `LIBRARY` in a backward file, an `INSTANCE` in a library forward file, a `COND` in a `NET`, a header item after the first instance, or a `TIMESCALE` in a forward file. The message names the keyword and the place. Severity: error.",
    },
    CodeInfo {
        code: SAF0110,
        summary: "SAIF divider not supported",
        explanation: "The hierarchy divider is a character other than `/` and `.` (I.3.3.9). Only these two are allowed. Severity: error.",
    },
    CodeInfo {
        code: SAF0111,
        summary: "SAIF time scale not valid",
        explanation: "The `TIMESCALE` has a factor other than 1, 10 or 100, a unit other than `s`, `ms`, `us`, `ns`, `ps` or `fs`, or only one of the two (I.3.3.10). Severity: error.",
    },
    CodeInfo {
        code: SAF0112,
        summary: "SAIF direction or version not valid",
        explanation: "The `DIRECTION` string is not `backward` or `forward`, the second string of `SAIFVERSION` is not `lib` or `LIB`, or the strings disagree: a `lib` marker with `backward`, or a library forward file (`lib`) that is not `forward`. The kind of file follows from them (I.3.3.3, I.4.3.1). Severity: error.",
    },
    CodeInfo {
        code: SAF0113,
        summary: "SAIF attribute twice in one entry",
        explanation: "A net or port has the same simple attribute twice, for example two `T1`. The reader does not choose between the values. Remove one. Severity: error.",
    },
    CodeInfo {
        code: SAF0114,
        summary: "SAIF COND_DEFAULT not allowed",
        explanation: "The `COND_DEFAULT` items of a toggle construct break the rule of I.3.7 and I.3.9: more than one without an edge, one without an edge together with one that has an edge, more than two, or two with the same edge. Severity: error.",
    },
    CodeInfo {
        code: SAF0115,
        summary: "SAIF nesting too deep",
        explanation: "Instances, or the parentheses and `!` of a conditional expression, nest deeper than the limit of the reader (256 for instances, 128 for expressions). The limit keeps the stack bounded. The message gives the limit. Severity: error.",
    },
    CodeInfo {
        code: SAF0116,
        summary: "SAIF reader stopped after too many errors",
        explanation: "The file has more errors than the reader lists (100). The last error says so. Fix the first errors and read again. Severity: error.",
    },
    CodeInfo {
        code: SAF0117,
        summary: "SAIF escape without a character",
        explanation: "A backslash at the end of a word is followed by white space or the end of the file, but an escape needs a non-white-space character after it (I.2.9). Severity: error.",
    },
    CodeInfo {
        code: SAF0118,
        summary: "SAIF name twice in one instance",
        explanation: "A net name occurs twice among the nets of one instance, or a port name twice among its ports. Both entries are kept in file order. The message gives the number of names and the first of them with their instance. Severity: warning.",
    },
    CodeInfo {
        code: SAF0119,
        summary: "SAIF header item absent",
        explanation: "The header has no `DESIGN`, `DATE`, `VENDOR`, `PROGRAM_NAME` or `PROGRAM_VERSION` construct, or has it without a string. They are information only; the model has no value for them. The message names them. Severity: note.",
    },
    CodeInfo {
        code: SAF0120,
        summary: "SAIF published default used",
        explanation: "The header has no `DIVIDER` or no value for it, or a backward file has no `TIMESCALE` or no value for it. The reader takes the default of the annex: the divider `.` (I.3.3.9) and the time scale 1 ns (I.3.3.10). The message names the item. Severity: note.",
    },
    CodeInfo {
        code: SAF0121,
        summary: "SAIF version is not 2.0",
        explanation: "The `SAIFVERSION` string is not `2.0`, the version of the annex. The reader reads the file by the grammar of 2.0. Severity: note.",
    },
    CodeInfo {
        code: SAF0122,
        summary: "SAIF time scale written without a space",
        explanation: "The `TIMESCALE` has the factor and the unit in one word, such as `1ps`. The annex shows them as two tokens (`1 ps`). The reader splits the word. Severity: note.",
    },
    CodeInfo {
        code: SAF0123,
        summary: "SAIF IOPATH in the form of the annex example",
        explanation: "An `IOPATH` group of a state- and path-dependent item has the pins in its own parentheses and the toggle attribute after it: `COND A (RISE) (IOPATH B) (TC 2)`. The annex example of I.3.10.3 writes it so; the grammar of I.3.9 puts the attribute inside: `(IOPATH B (TC 2))`. The reader reads both and gives the same model. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_valid_unique_and_state_their_severity() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid(), "{s}");
            assert!(s.starts_with("SAF"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            let sev = match c.severity() {
                sc_api::diag::Severity::Error => "error",
                sc_api::diag::Severity::Warning => "warning",
                sc_api::diag::Severity::Note => "note",
            };
            assert!(c.explanation.ends_with(&format!("Severity: {sev}.")), "{s}");
            assert_eq!(c.explanation.matches("Severity: ").count(), 1, "{s}");
        }
        assert_eq!(CODES.len(), 23);
    }
}
