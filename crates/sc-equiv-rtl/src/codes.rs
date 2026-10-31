//! The diagnostic codes of this crate (`EQV0100` to `EQV0199`).

use sc_api::diag::{Code, CodeInfo};

/// A slang construct that the RTL mapping does not support.
pub const EQV0101: Code = Code::error("EQV0101");
/// A slang kind that is not in the inventory of the pinned slang.
pub const EQV0102: Code = Code::error("EQV0102");
/// The slang AST JSON is not valid JSON, or not what the serializer writes.
pub const EQV0104: Code = Code::error("EQV0104");
/// A link of the slang AST JSON names a symbol that the file does not hold.
pub const EQV0105: Code = Code::error("EQV0105");
/// The slang AST JSON nests deeper than the reader allows.
pub const EQV0106: Code = Code::error("EQV0106");
/// A constant value of the slang AST JSON is not in the form slang prints.
pub const EQV0107: Code = Code::error("EQV0107");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0101,
        summary: "slang construct not supported by the RTL mapping",
        explanation: "The golden design uses a construct, named by its slang enum and value \
                      such as `StatementKind::Case`, that is in the inventory of the pinned \
                      slang but that the equivalence RTL mapping does not support. The \
                      equivalence check refuses the design instead of guessing a meaning. \
                      Rewrite the construct, or wait for the mapping to support it. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0102,
        summary: "slang kind not in the inventory",
        explanation: "The slang output names a kind, as an enum and a value, that is not in \
                      the inventory of the pinned slang (`data/slang-kinds.tsv`). The output \
                      comes from another slang than the pinned one, or the inventory is out of \
                      date: run `cargo xtask equiv kinds` under `nix develop .#synth`. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0104,
        summary: "slang AST JSON is malformed",
        explanation: "The text of the slang AST JSON is not valid JSON, is not an object with \
                      the members `design` and `definitions` that slang's serializer writes at \
                      the top, or a node lacks its `kind`, its `name` or another member the \
                      reader needs, or has it in a type the serializer never writes. The file \
                      is damaged, cut short, or not the output of the `--ast-json` mode of the \
                      pinned slang worker. Run the worker again. Severity: error.",
    },
    CodeInfo {
        code: EQV0105,
        summary: "link to an unknown symbol in the slang AST JSON",
        explanation: "A member of the slang AST JSON that links to another symbol, written as \
                      `<address> <name>`, names an address that no node `addr` of the file \
                      has. The links of one file are resolved inside that file only, so the \
                      file is cut, edited, or joined from several runs. Run the worker again \
                      on the whole design. Severity: error.",
    },
    CodeInfo {
        code: EQV0106,
        summary: "slang AST JSON nests too deep",
        explanation: "The brackets and braces of the slang AST JSON nest deeper than the cap \
                      of the reader (65536 levels, far above what a design of the supported \
                      constructs writes). The reader counts the depth of the raw bytes before \
                      it parses, so deep input cannot overflow the stack. The file is not the \
                      output of slang's serializer. Severity: error.",
    },
    CodeInfo {
        code: EQV0107,
        summary: "constant value not in slang's printed form",
        explanation: "A `constant` member of the slang AST JSON, or the value of a numeric \
                      literal, is not in the form slang prints for its type: a decimal \
                      integer, a sized literal such as `4'b10x1` with digits of its base, or a \
                      real number. The reader does not guess a value from text it does not \
                      know. Severity: error.",
    },
];
