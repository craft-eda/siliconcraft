//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// Verilog syntax error.
pub const VLG0001: Code = Code::error("VLG0001");
/// A Verilog construct the reader rejects (error).
pub const VLG0002: Code = Code::error("VLG0002");
/// A Verilog construct the reader ignores (note, folded per construct).
pub const VLG0003: Code = Code::note("VLG0003");
/// An undefined macro or unknown directive in Verilog (error).
pub const VLG0004: Code = Code::error("VLG0004");
/// A Verilog number or range value that is not valid or out of range.
pub const VLG0005: Code = Code::error("VLG0005");
/// A Verilog limit exceeded (nesting depth, bit count, or rows and assign bits of the design).
pub const VLG0006: Code = Code::error("VLG0006");
/// A `UPF_` attribute in a netlist (error).
pub const VLG0007: Code = Code::error("VLG0007");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: VLG0001,
        summary: "Verilog syntax error",
        explanation: "The Verilog text breaks the syntax: an unclosed comment, string or \
                      attribute, a missing `;`, `)` or `endmodule`, a name that is not valid \
                      UTF-8 or a token in the wrong place. The location is the byte range of \
                      the problem. Severity: error.",
    },
    CodeInfo {
        code: VLG0002,
        summary: "Verilog construct not supported",
        explanation: "The Verilog file uses a construct that is not part of the structural subset, \
                      such as behavioural code, `generate`, a primitive gate, a parameter \
                      override, `.*` or an operator. The message names the construct and says why. \
                      Rewrite the netlist in the structural subset. Severity: error.",
    },
    CodeInfo {
        code: VLG0003,
        summary: "Verilog construct ignored",
        explanation: "The Verilog file uses a construct that does not change connectivity, such as \
                      `timescale`, an attribute or a `specify` block, and the reader skips it. The \
                      note says what is lost. One note per construct, with a count. The reader \
                      coverage page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: VLG0004,
        summary: "undefined macro or unknown Verilog directive",
        explanation: "The Verilog file uses a backtick name that the reader does not know. Nothing \
                      is preprocessed, so a macro use is never defined. Preprocess the netlist \
                      first. Severity: error.",
    },
    CodeInfo {
        code: VLG0005,
        summary: "Verilog number or range not valid",
        explanation: "A number in the Verilog file has a digit that its base does not allow, \
                      a size of zero, a value that does not fit its size (a digit that \
                      differs from the extension digit would be cut off), an operation that \
                      overflows or divides by zero, or a range bound or select outside the \
                      32-bit integers or equal to -2147483648, which the database reserves. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0006,
        summary: "Verilog limit exceeded",
        explanation: "The Verilog file nests concatenations or parentheses deeper than \
                      `MAX_DEPTH`, builds more than `MAX_BITS` bits in one declaration, one \
                      expression or one replication, has constants that add up to more \
                      bits than the file can describe, or the design has more net bits, \
                      port rows, pin rows and assign bits than the loader accepts \
                      for its text: 2^26 and 8 for each byte, at most what the 32-bit IDs \
                      can number. Severity: error.",
    },
    CodeInfo {
        code: VLG0007,
        summary: "UPF attribute in the netlist",
        explanation: "An attribute instance in the Verilog file has a name that starts with \
                      `UPF_`. IEEE Std 1801-2018 clause 5.6 defines such attributes as power \
                      intent on the design. The reader does not take power intent from a \
                      netlist, and a dropped one would change the power design without a \
                      trace. The message names the attribute and the object it is on. Put the \
                      power intent in a UPF file. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn verilog_reader_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("VLG000"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 7);
    }
}
