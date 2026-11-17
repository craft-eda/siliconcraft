//! The diagnostic codes of the SPEF writer.

use sc_api::diag::{Code, CodeInfo};

/// A name the SPEF writer cannot write (empty, control or non-ASCII character, trailing backslash).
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

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SPF0001,
        summary: "name cannot be written in SPEF",
        explanation: "A design, net, instance, pin, port or cell name given to the SPEF writer is \
                      empty, has a control character or a character outside ASCII, or ends in a \
                      backslash. The writer escapes other special characters with a backslash, \
                      but it cannot write these. Rename the object. Nothing is written. \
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
                      digits gives the same text for both. Rename the instance or the pin, or \
                      write the name map. Nothing is written. Severity: error.",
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
            assert!(c.explanation.ends_with("Severity: error."), "{s}");
        }
        let declared = [
            SPF0001, SPF0002, SPF0003, SPF0004, SPF0005, SPF0006, SPF0007, SPF0008,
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
