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
/// A type of the design that the model cannot represent.
pub const EQV0111: Code = Code::error("EQV0111");
/// More than one driver of one bit.
pub const EQV0112: Code = Code::error("EQV0112");
/// Hierarchical reference into another instance.
pub const EQV0113: Code = Code::error("EQV0113");
/// Two-state conversion of a value that may be x.
pub const EQV0114: Code = Code::error("EQV0114");
/// Library cell instance without a Liberty input.
pub const EQV0115: Code = Code::error("EQV0115");
/// Unknown module that the Liberty input does not hold.
pub const EQV0116: Code = Code::error("EQV0116");
/// Predefined integer type read with its default sign.
pub const EQV0117: Code = Code::note("EQV0117");
/// Event list not in a supported form.
pub const EQV0121: Code = Code::error("EQV0121");
/// Inferred latch.
pub const EQV0122: Code = Code::error("EQV0122");
/// Loop bound is not a constant.
pub const EQV0123: Code = Code::error("EQV0123");
/// Function or task with side effects.
pub const EQV0124: Code = Code::error("EQV0124");
/// Reset branch with a partial or non-constant assignment.
pub const EQV0126: Code = Code::error("EQV0126");
/// Loop above the unroll cap.
pub const EQV0127: Code = Code::error("EQV0127");
/// Initial or final block ignored.
pub const EQV0128: Code = Code::note("EQV0128");
/// Assertion ignored.
pub const EQV0129: Code = Code::note("EQV0129");
/// Delay ignored.
pub const EQV0130: Code = Code::note("EQV0130");
/// Interface construct outside the mapped forms.
pub const EQV0131: Code = Code::error("EQV0131");
/// Streaming operand outside the mapped forms.
pub const EQV0132: Code = Code::error("EQV0132");
/// Array form outside the mapped forms.
pub const EQV0133: Code = Code::error("EQV0133");
/// Three-state form outside the mapped forms.
pub const EQV0134: Code = Code::error("EQV0134");
/// System task call ignored.
pub const EQV0136: Code = Code::note("EQV0136");
/// Static subroutine variable with an initialiser.
pub const EQV0137: Code = Code::error("EQV0137");
/// Procedural assignment of z to a variable.
pub const EQV0138: Code = Code::error("EQV0138");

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
    CodeInfo {
        code: EQV0111,
        summary: "a type of the design that the model cannot represent",
        explanation: "A signal, parameter or expression of the golden design has a type \
                      that the equivalence model cannot hold: a real or shortreal, a \
                      string, a class, a dynamic or associative array, a queue, a tagged \
                      union, or an integral type wider than the cap of the mapping \
                      (1048576 bits). The model holds bit vectors only. Remove the \
                      object from the logic that the check compares, or give it an \
                      integral type. Fixed-size unpacked arrays are mapped by the array \
                      rules and do not raise this code. Severity: error.",
    },
    CodeInfo {
        code: EQV0112,
        summary: "more than one driver of one bit",
        explanation: "A bit of a variable or net of the golden design is driven by more \
                      than one source that the mapping can merge no further: two \
                      continuous assignments, two always blocks, or a continuous \
                      assignment and a procedural assignment. Only a three-state net may \
                      have several drivers, and only through the three-state rules. The \
                      mapping refuses the design instead of picking a winner. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0113,
        summary: "hierarchical reference into another instance",
        explanation: "An expression reads or writes a signal of another instance through \
                      a hierarchical name. Only references to local generate and block \
                      scopes of the same module body are mapped. Pass the signal through \
                      a port. Severity: error.",
    },
    CodeInfo {
        code: EQV0114,
        summary: "two-state conversion of a value that may be x",
        explanation: "A four-state value is converted to a two-state type (IEEE \
                      1800-2023 6.11.2, p. 110: unknown bits become 0), the value is not \
                      a constant, and the mapping cannot show that it is never x: its \
                      cone holds an x constant, a division or remainder, a dynamic part \
                      select, or a signal that the caller marked as possibly x. The \
                      model has no operator that turns an x into 0, so it cannot say \
                      what the converted value is. A constant is converted exactly. Make \
                      the source two-state or remove the x source. Severity: error.",
    },
    CodeInfo {
        code: EQV0115,
        summary: "library cell instance without a Liberty input",
        explanation: "The golden design instantiates a module that is a library cell, \
                      but the check was given no Liberty library to describe its ports \
                      and function. Give the check the Liberty file. Severity: error.",
    },
    CodeInfo {
        code: EQV0116,
        summary: "unknown module that the Liberty input does not hold",
        explanation: "The golden design instantiates a module that has no definition in \
                      the sources and that the Liberty input does not hold either, so \
                      the check cannot say what it is. Add the source or the library. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0117,
        summary: "predefined integer type read with its default sign",
        explanation: "The slang AST JSON does not say whether a predefined integer type \
                      (byte, shortint, int, longint, integer, time) was declared with \
                      `signed` or `unsigned`. The mapping reads the default of IEEE \
                      1800-2023 6.11.3 (p. 110): signed, except time. A signal declared \
                      `int unsigned` is therefore read as signed until the serializer \
                      writes the sign. The note names the first position. Severity: \
                      note.",
    },
    CodeInfo {
        code: EQV0121,
        summary: "event list not in a supported form",
        explanation: "An always block has an event list that is not one of the forms the \
                      mapping reads: a clock edge with optional asynchronous reset \
                      edges, or a combinational list. Rewrite the block as always_ff, \
                      always_comb or always_latch. Severity: error.",
    },
    CodeInfo {
        code: EQV0122,
        summary: "inferred latch",
        explanation: "A combinational always block assigns a variable on some paths only \
                      and the block is not an always_latch. The check refuses the \
                      inferred latch instead of guessing its enable. Assign the variable \
                      on every path or write an always_latch. Severity: error.",
    },
    CodeInfo {
        code: EQV0123,
        summary: "loop bound is not a constant",
        explanation: "A loop of a procedural block has a bound that is not a constant \
                      after elaboration, so the mapping cannot unroll it. Use a constant \
                      bound. Severity: error.",
    },
    CodeInfo {
        code: EQV0124,
        summary: "function or task with side effects",
        explanation: "A function or task called from the design has effects that the \
                      mapping does not model: it writes a variable outside its own scope \
                      other than the documented static-variable rule, or it blocks. \
                      Rewrite it as a pure function. Severity: error.",
    },
    CodeInfo {
        code: EQV0126,
        summary: "reset branch with a partial or non-constant assignment",
        explanation: "The reset branch of a clocked block assigns a register bit on some \
                      paths only, or assigns a value that is not a constant. The model \
                      resets a register to a constant. Assign a constant to the register \
                      on every path of the reset branch. Severity: error.",
    },
    CodeInfo {
        code: EQV0127,
        summary: "loop above the unroll cap",
        explanation: "A loop of a procedural block iterates more often than the cap of \
                      the mapping, so the check does not unroll it. Reduce the iteration \
                      count or restructure the loop. Severity: error.",
    },
    CodeInfo {
        code: EQV0128,
        summary: "initial or final block ignored",
        explanation: "The design has an initial or final block. The mapping ignores it; \
                      initial values are read from declarations as documented. Severity: \
                      note.",
    },
    CodeInfo {
        code: EQV0129,
        summary: "assertion ignored",
        explanation: "The design has an assertion, assumption or cover directive. The \
                      mapping ignores it; it has no effect on the signals that the check \
                      compares. Severity: note.",
    },
    CodeInfo {
        code: EQV0130,
        summary: "delay ignored",
        explanation: "The design has a delay. The mapping ignores it; the model has one \
                      step per clock cycle. Severity: note.",
    },
    CodeInfo {
        code: EQV0131,
        summary: "interface construct outside the mapped forms",
        explanation: "The design uses an interface, modport or virtual interface in a \
                      form the mapping does not read. Use the mapped forms or flatten \
                      the interface into ports. Severity: error.",
    },
    CodeInfo {
        code: EQV0132,
        summary: "streaming operand outside the mapped forms",
        explanation: "A streaming concatenation has an operand or a slice size that the \
                      mapping does not read. Use the mapped forms. Severity: error.",
    },
    CodeInfo {
        code: EQV0133,
        summary: "array form outside the mapped forms",
        explanation: "The design uses an unpacked array in a form that the mapping does \
                      not read. Use the mapped forms. Severity: error.",
    },
    CodeInfo {
        code: EQV0134,
        summary: "three-state form outside the mapped forms",
        explanation: "The design drives a net with z in a form that the mapping does not \
                      read as a three-state driver. Use a conditional assignment of z or \
                      a bufif style driver. Severity: error.",
    },
    CodeInfo {
        code: EQV0136,
        summary: "system task call ignored",
        explanation: "The design calls a system task such as $display or $finish. The \
                      mapping ignores the call. Severity: note.",
    },
    CodeInfo {
        code: EQV0137,
        summary: "static subroutine variable with an initialiser",
        explanation: "A function or task has a static variable with an initialiser. The \
                      value at the first call and the order of calls are not part of the \
                      model. Initialise the variable in the body or make it automatic. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0138,
        summary: "procedural assignment of z to a variable",
        explanation: "A procedural block assigns z to a variable that is not a \
                      three-state net. The model has no z rail for variables. Drive a \
                      net with a continuous assignment instead. Severity: error.",
    },
];
