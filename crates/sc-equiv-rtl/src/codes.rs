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
/// The file holds a kind that the mapping refuses (a note).
pub const EQV0108: Code = Code::note("EQV0108");
/// The file holds a kind that the mapping reads and drops (a note).
pub const EQV0109: Code = Code::note("EQV0109");
/// The reader cannot start its thread.
pub const EQV0110: Code = Code::error("EQV0110");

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
        explanation: "The slang AST JSON nests deeper than the reader accepts: more than 8192 \
                      levels of brackets and braces, or more than 64 levels of lists and plain \
                      objects inside one node. The reader counts the depth of the raw bytes \
                      before it parses, so deep input cannot overflow the stack. The file is \
                      not the output of slang's serializer, or a design needs a larger cap. \
                      Severity: error.",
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
    CodeInfo {
        code: EQV0108,
        summary: "the file holds a construct the mapping refuses",
        explanation: "The slang AST JSON holds a node of a kind, named by its slang enum and \
                      value, that the equivalence RTL mapping refuses. The note gives the \
                      first position and the count. The check refuses the design with EQV0101 \
                      only if a mapping rule reads such a node. Severity: note.",
    },
    CodeInfo {
        code: EQV0109,
        summary: "the file holds a construct the mapping reads and drops",
        explanation: "The slang AST JSON holds a node of a kind that the equivalence RTL \
                      mapping reads and drops without meaning. The note gives the first \
                      position and the count. Severity: note.",
    },
    CodeInfo {
        code: EQV0110,
        summary: "cannot start the thread of the slang AST JSON reader",
        explanation: "The reader parses on a thread with a stack for the deepest nesting it \
                      accepts, and the system refused to start it, usually for lack of memory \
                      or address space. Nothing was read. Free memory and run again. \
                      Severity: error.",
    },
];
