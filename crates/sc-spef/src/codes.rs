//! The diagnostic codes of the SPEF writer (`SPF00xx`) and reader (`SPF01xx`).

use craft_api::diag::{Code, CodeInfo};

/// A name the SPEF writer cannot write (empty, control or non-ASCII character).
pub const SPF0001: Code = Code::error("SPF0001");
/// A value the SPEF writer cannot write because it is not finite.
pub const SPF0002: Code = Code::error("SPF0002");
/// Two nets given to the SPEF writer have the same name.
pub const SPF0003: Code = Code::error("SPF0003");
/// A capacitor or resistor node of a net that is not a connection of the net.
pub const SPF0004: Code = Code::error("SPF0004");
/// A pin whose SPEF text equals that of an internal node of its net.
pub const SPF0005: Code = Code::error("SPF0005");
/// A value outside the range the SPEF writer writes.
pub const SPF0006: Code = Code::error("SPF0006");
/// The output of the SPEF writer could not be written.
pub const SPF0007: Code = Code::error("SPF0007");
/// The partner of a coupling capacitor is a node of a net that is not written.
pub const SPF0008: Code = Code::error("SPF0008");

/// The SPEF text is not valid UTF-8.
pub const SPF0101: Code = Code::error("SPF0101");
/// A comment or a quoted string is not closed.
pub const SPF0102: Code = Code::error("SPF0102");
/// A token that the grammar does not allow at this place.
pub const SPF0103: Code = Code::error("SPF0103");
/// The SPEF text ends inside a construct.
pub const SPF0104: Code = Code::error("SPF0104");
/// A header item that the reader needs is missing.
pub const SPF0105: Code = Code::error("SPF0105");
/// A unit word or scale that the reader does not support.
pub const SPF0106: Code = Code::error("SPF0106");
/// A divider, delimiter or bus delimiter that the reader does not support.
pub const SPF0107: Code = Code::error("SPF0107");
/// A name map index that has no usable entry.
pub const SPF0108: Code = Code::error("SPF0108");
/// A name map index that is defined twice.
pub const SPF0109: Code = Code::error("SPF0109");
/// A number that is not a finite number in the form of the format.
pub const SPF0110: Code = Code::error("SPF0110");
/// A direction that is not `I`, `O` or `B`.
pub const SPF0111: Code = Code::error("SPF0111");
/// A name or node whose text cannot be read.
pub const SPF0112: Code = Code::error("SPF0112");
/// A value written as a min:typ:max triple.
pub const SPF0113: Code = Code::error("SPF0113");
/// Two nets with the same name.
pub const SPF0114: Code = Code::error("SPF0114");
/// A capacitor or resistor node that is an internal node of another net.
pub const SPF0115: Code = Code::error("SPF0115");
/// The reader stopped after too many errors.
pub const SPF0117: Code = Code::error("SPF0117");
/// A net section kind that the reader does not support.
pub const SPF0118: Code = Code::error("SPF0118");
/// A header item that occurs twice.
pub const SPF0119: Code = Code::error("SPF0119");
/// A construct skipped because the reader ignores it.
pub const SPF0120: Code = Code::note("SPF0120");
/// A keyword that is in no construct table row.
pub const SPF0121: Code = Code::error("SPF0121");
/// A gzip-compressed SPEF file whose stream is damaged.
pub const SPF0122: Code = Code::error("SPF0122");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SPF0001,
        summary: "name cannot be written in SPEF",
        explanation: "A design, net, instance, pin, port or cell name given to the SPEF writer is \
                      empty, has a control character or a character outside ASCII; the design name \
                      also cannot have a quote or a backslash, which the header text cannot \
                      hold. The writer escapes other special characters of the other names with \
                      a backslash, but it cannot write these. Rename the object. Nothing is written. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0002,
        summary: "SPEF value is not finite",
        explanation: "A capacitance, resistance or coordinate given to the SPEF writer is NaN or \
                      infinite, which SPEF has no text for. Fix the extraction that produced it. \
                      Nothing is written. Severity: error.",
    },
    CodeInfo {
        code: SPF0003,
        summary: "two SPEF nets have the same name",
        explanation: "Two nets given to the SPEF writer have the same name after escaping, so a \
                      reader could not tell their parasitics apart. Give each net one entry. \
                      Nothing is written. Severity: error.",
    },
    CodeInfo {
        code: SPF0004,
        summary: "SPEF node is not in the net",
        explanation: "A capacitor or resistor of a net names a port or an instance pin that is \
                      not in the connections of the net. The file would not describe a net that \
                      a reader can connect. Add the connection or fix the node. Nothing is \
                      written. Severity: error.",
    },
    CodeInfo {
        code: SPF0005,
        summary: "SPEF pin text equals an internal node",
        explanation: "Without a name map an internal node is written `<net>:<n>` and a pin \
                      `<instance>:<pin>`. An instance named like the net with a pin named by \
                      digits gives the same text for both. The same holds for such a pin in a \
                      capacitor or resistor and any net named like its instance. Rename the \
                      instance or the pin, or write the name map. Nothing is written. Severity: error.",
    },
    CodeInfo {
        code: SPF0006,
        summary: "SPEF value out of range",
        explanation: "A capacitance or resistance is negative, or a capacitance, resistance or \
                      coordinate is nonzero with a magnitude below 1e-12 or above 1e12. The \
                      writer writes only that range, which a single-precision reader reads \
                      back. Fix the extraction that produced it. Nothing is written. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0007,
        summary: "SPEF output cannot be written",
        explanation: "The sink given to the SPEF writer refused the text. The message names the \
                      cause. Check the path and the permissions. Severity: error.",
    },
    CodeInfo {
        code: SPF0008,
        summary: "SPEF coupling partner is in an unknown net",
        explanation: "The partner of a coupling capacitor is an internal node of a net that is \
                      not among the nets given to the SPEF writer, so the file would name a net \
                      it does not describe. Add the net or fix the partner. Nothing is written. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0101,
        summary: "SPEF text is not UTF-8",
        explanation: "The SPEF reader reads text. The message gives the line of the first byte \
                      that is not valid UTF-8. Convert the file or fix the extraction that \
                      wrote it. Severity: error.",
    },
    CodeInfo {
        code: SPF0102,
        summary: "SPEF comment or string not closed",
        explanation: "A `/*` comment or a quoted string has no end before the end of the file. \
                      The message gives the line where it starts. Close it. Severity: error.",
    },
    CodeInfo {
        code: SPF0103,
        summary: "unexpected token in SPEF",
        explanation: "A token is not what the grammar of the SPEF section allows at this \
                      place, for example a keyword where a name is expected, a name where a \
                      quoted string is expected, or a keyword of another section. The message \
                      names what was expected. Severity: error.",
    },
    CodeInfo {
        code: SPF0104,
        summary: "SPEF ends inside a construct",
        explanation: "The file ends before a section has its `*END` or before an entry has all \
                      its tokens. The message names what is missing. The file may be cut off. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0105,
        summary: "SPEF header item missing",
        explanation: "The reader needs `*SPEF`, `*DESIGN`, `*DIVIDER`, `*DELIMITER`, \
                      `*BUS_DELIMITER`, `*T_UNIT`, `*C_UNIT` and `*R_UNIT` before the first \
                      section: it has no default for them and cannot read names or values \
                      without them. Add the item. Severity: error.",
    },
    CodeInfo {
        code: SPF0106,
        summary: "SPEF unit not supported",
        explanation: "A unit scale is not a positive number, or a unit word is not one the \
                      reader converts: NS or PS for time, PF or FF for capacitance, OHM or \
                      KOHM for resistance, HENRY, MH or UH for inductance. Severity: error.",
    },
    CodeInfo {
        code: SPF0107,
        summary: "SPEF delimiter not supported",
        explanation: "The hierarchy divider or the pin delimiter is not one of `.` `/` `|` `:`, \
                      the two are the same character, or the bus delimiter is not one of \
                      `[]`, `{}`, `()`, `<>`, `:` or `.`. Severity: error.",
    },
    CodeInfo {
        code: SPF0108,
        summary: "SPEF name map index without entry",
        explanation: "A name uses `*<n>`, but the name map has no entry for the index, or the \
                      index is too large to be one. Add the entry to `*NAME_MAP`. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0109,
        summary: "SPEF name map index defined twice",
        explanation: "Two entries of `*NAME_MAP` have the same index, so a reader could not \
                      tell which name is meant. Give each index one entry. Severity: error.",
    },
    CodeInfo {
        code: SPF0110,
        summary: "SPEF number not valid",
        explanation: "A token that must be a number or an integer is neither, or it is not \
                      finite (too large for a double, or too large after the unit scale is \
                      applied). The number form is an optional sign, digits with an optional \
                      point and an optional exponent. Severity: error.",
    },
    CodeInfo {
        code: SPF0111,
        summary: "SPEF direction not I, O or B",
        explanation: "The direction of a port or pin is not one of the letters `I`, `O` and \
                      `B`. Severity: error.",
    },
    CodeInfo {
        code: SPF0112,
        summary: "SPEF name cannot be read",
        explanation: "A node has an empty part before or after the delimiter, has a node number \
                      that does not fit 32 bits, or an `*I` connection or a pin has no pin \
                      delimiter. The message names the text. Severity: error.",
    },
    CodeInfo {
        code: SPF0113,
        summary: "SPEF triple value not supported",
        explanation: "A value is written as `min:typ:max`. The reader reads single values only \
                      and does not choose one of the three for you. Write the value you want. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0114,
        summary: "SPEF net defined twice",
        explanation: "Two `*D_NET` sections name the same net after the name map and the \
                      escapes are resolved, so the parasitics of the net would be ambiguous. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0115,
        summary: "SPEF node belongs to another net",
        explanation: "A node of a capacitor, or of a resistor, is an internal \
                      node `<net>:<n>` of a net other than the one the section describes. A \
                      coupling capacitor needs one node of this net and may have the other in \
                      another net; a ground capacitor and a resistor need all nodes in this net. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0117,
        summary: "SPEF reader stopped after too many errors",
        explanation: "The reader found 100 errors and stopped, so that a bad file does not fill \
                      memory with messages. Fix the first errors and read again. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0118,
        summary: "SPEF net kind not supported",
        explanation: "A `*R_NET`, `*D_PNET` or `*R_PNET` section describes a reduced or a \
                      physical net. The model holds the parasitic network of `*D_NET` only, so \
                      the net would have no parasitics. The reader skips to the `*END` of the \
                      section to find the next error. Severity: error.",
    },
    CodeInfo {
        code: SPF0119,
        summary: "SPEF header item twice",
        explanation: "A header keyword occurs twice, and the reader does not choose between \
                      the two values. Severity: error.",
    },
    CodeInfo {
        code: SPF0120,
        summary: "SPEF construct ignored",
        explanation: "The reader skips a construct that it does not use, and skipping it \
                      cannot change a result: a load, a slew, a driving cell, the coordinates \
                      of an internal node, a routing confidence, an inductor, a power or ground \
                      net list, a physical port or an entity definition. One note per construct \
                      gives the count and the first line. Severity: note.",
    },
    CodeInfo {
        code: SPF0121,
        summary: "SPEF keyword unknown",
        explanation: "A word that starts with `*` and is not a keyword of the SPEF reference \
                      the reader follows. Severity: error.",
    },
    CodeInfo {
        code: SPF0122,
        summary: "a gzip-compressed SPEF file does not decompress",
        explanation: "The SPEF file starts with the gzip magic bytes (1f 8b), so it is read as \
                      gzip, and the stream is damaged: a bad header, a failed checksum or \
                      length check, bad compressed data, or a file that ends before the end of \
                      the stream. The message names the file and what the decoder found. A file \
                      is taken as gzip by its first two bytes, never by its name, and all its \
                      members are read one after the other. Nothing is stored. Compress the \
                      file again from its source. Severity: error.",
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
            assert!(s.starts_with("SPF"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            let sev = match c.severity() {
                craft_api::diag::Severity::Error => "error",
                craft_api::diag::Severity::Warning => "warning",
                craft_api::diag::Severity::Note => "note",
            };
            assert!(c.explanation.ends_with(&format!("Severity: {sev}.")), "{s}");
            assert_eq!(c.explanation.matches("Severity: ").count(), 1, "{s}");
        }
        let declared = [
            SPF0001, SPF0002, SPF0003, SPF0004, SPF0005, SPF0006, SPF0007, SPF0008, SPF0101,
            SPF0102, SPF0103, SPF0104, SPF0105, SPF0106, SPF0107, SPF0108, SPF0109, SPF0110,
            SPF0111, SPF0112, SPF0113, SPF0114, SPF0115, SPF0117, SPF0118, SPF0119, SPF0120,
            SPF0121, SPF0122,
        ];
        for d in &declared {
            assert_eq!(
                CODES.iter().filter(|c| c.code == *d).count(),
                1,
                "{}",
                d.as_str()
            );
        }
        assert_eq!(CODES.len(), declared.len());
    }
}
