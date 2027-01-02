//! The diagnostic codes of this crate (`EQV0100` to `EQV0199`).

use craft_api::diag::{Code, CodeInfo};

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
// `EQV0114` (a two-state conversion of a value that may be x) is retired and never reused: an x that reaches a two-state
// conversion is a don't care (semantics page, rule "Two-state conversion keeps x").
/// Library cell instance without a Liberty input.
pub const EQV0115: Code = Code::error("EQV0115");
/// Unknown module that the Liberty input does not hold.
pub const EQV0116: Code = Code::error("EQV0116");
/// The sign of a type is missing from the AST JSON.
pub const EQV0117: Code = Code::error("EQV0117");
/// Conversion kind missing from the AST JSON.
pub const EQV0118: Code = Code::error("EQV0118");
// `EQV0119` (a two-state value selected with an index that may be x) is retired and never
// reused: the select reads 0 for such an index (IEEE 1800-2023 11.5.1, p. 295).
/// Bit-count function of a value that may be x.
pub const EQV0120: Code = Code::error("EQV0120");
/// Event list not in a supported form.
pub const EQV0121: Code = Code::error("EQV0121");
/// Inferred latch.
pub const EQV0122: Code = Code::error("EQV0122");
/// Loop bound is not a constant.
pub const EQV0123: Code = Code::error("EQV0123");
/// Function or task with side effects.
pub const EQV0124: Code = Code::error("EQV0124");
/// Expression or type nests too deeply.
pub const EQV0125: Code = Code::error("EQV0125");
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
/// A size is above the caps of the mapping.
pub const EQV0135: Code = Code::error("EQV0135");
/// System task call ignored.
pub const EQV0136: Code = Code::note("EQV0136");
/// Static subroutine variable with an initialiser.
pub const EQV0137: Code = Code::error("EQV0137");
/// Procedural assignment of z to a variable.
pub const EQV0138: Code = Code::error("EQV0138");
/// Sizing invariant of slang violated.
pub const EQV0139: Code = Code::error("EQV0139");
// `EQV0140` (a two-state division by a divisor that may be zero) is retired and never reused: an x that reaches a two-state
// conversion is a don't care (semantics page, rule "Two-state conversion keeps x").
/// The top module is not in the AST.
pub const EQV0141: Code = Code::error("EQV0141");
/// Two ports share one internal symbol.
pub const EQV0142: Code = Code::error("EQV0142");
/// Internal error of the hierarchy mapping.
pub const EQV0143: Code = Code::error("EQV0143");
/// A module body instantiates itself.
pub const EQV0144: Code = Code::error("EQV0144");
/// A port has no internal symbol in its body.
pub const EQV0145: Code = Code::error("EQV0145");
/// Hierarchy or generate nesting too deep.
pub const EQV0146: Code = Code::error("EQV0146");
/// A combinational block reads a variable bit before it assigns it.
pub const EQV0147: Code = Code::error("EQV0147");
/// An instance of a library cell connects a pin that the library does not list.
pub const EQV0148: Code = Code::error("EQV0148");
/// An instance of a library clock gate does not bind its clock, enable or gated clock pin.
pub const EQV0149: Code = Code::error("EQV0149");
/// An instance of a library cell connects one pin more than once.
pub const EQV0150: Code = Code::error("EQV0150");
// `EQV0151` (an x-able write index or return condition merging into a two-state variable) is retired and never reused: an x that reaches a two-state
// conversion is a don't care (semantics page, rule "Two-state conversion keeps x").
/// Statements nest too deeply.
pub const EQV0152: Code = Code::error("EQV0152");
// `EQV0153` (a `break` or `continue` under a condition that is not a constant) is retired and
// never reused: the loop runs under the guard of its jump flags (`map::proc_loop`).
/// An always block with an asynchronous reset edge is not in the supported form.
pub const EQV0154: Code = Code::error("EQV0154");
/// A latch is not in the clock gate form.
pub const EQV0155: Code = Code::error("EQV0155");
/// A variable is written by blocking and nonblocking assignments in one block.
pub const EQV0156: Code = Code::error("EQV0156");
/// A constant system function has no constant value from slang.
pub const EQV0157: Code = Code::error("EQV0157");
/// An assignment pattern form the mapping does not read.
pub const EQV0158: Code = Code::error("EQV0158");
/// A power with an operand that is not a constant, other than the base 2.
pub const EQV0159: Code = Code::error("EQV0159");
/// An interface port has no modport or no connected interface instance.
pub const EQV0160: Code = Code::error("EQV0160");
/// A modport member is not an input or output variable port.
pub const EQV0161: Code = Code::error("EQV0161");
/// An interface instance is an array, or has a port that is not an input.
pub const EQV0162: Code = Code::error("EQV0162");
/// An interface instantiated again with the same parameters has logic or an initial value.
pub const EQV0163: Code = Code::error("EQV0163");
/// A modport member that names an expression, not a signal.
pub const EQV0165: Code = Code::error("EQV0165");
/// An event list without edges leaves out a signal the body reads (a warning).
pub const EQV0164: Code = Code::warning("EQV0164");
/// A system task call that the mapping neither ignores nor maps.
pub const EQV0170: Code = Code::error("EQV0170");
/// An argument of an ignored system task has a side effect.
pub const EQV0171: Code = Code::error("EQV0171");
/// An unpacked struct has two-state and four-state members.
pub const EQV0172: Code = Code::error("EQV0172");
/// The action block of an assertion holds more than ignored system tasks.
pub const EQV0173: Code = Code::error("EQV0173");
/// An event control inside an assignment.
pub const EQV0174: Code = Code::error("EQV0174");
/// A recursive call that no constant bounds.
pub const EQV0180: Code = Code::error("EQV0180");
/// Calls nest deeper than the mapping follows.
pub const EQV0181: Code = Code::error("EQV0181");
/// Statements follow a return under a condition that may be x.
pub const EQV0182: Code = Code::error("EQV0182");
/// A call inlines more subroutine bodies than the budget of one call.
pub const EQV0183: Code = Code::error("EQV0183");
/// An instantiated module has an output and no body.
pub const EQV0184: Code = Code::error("EQV0184");

/// An unread variable with a non-constant initial value is dropped.
pub const EQV0190: Code = Code::note("EQV0190");
/// A variable with a non-constant initial value is read.
pub const EQV0191: Code = Code::error("EQV0191");
/// An unread variable that a combinational block assigns on some paths only is dropped.
pub const EQV0192: Code = Code::note("EQV0192");
/// Continuous assignments drive the same bits of a variable with the same constant.
pub const EQV0193: Code = Code::warning("EQV0193");
// `EQV0194` (a `?:` over an unpacked aggregate with a defined default on a condition that may be x) is retired and never reused: an x that reaches a two-state
// conversion is a don't care (semantics page, rule "Two-state conversion keeps x").
/// Black-box entries name a module of the gold RTL, but not exactly one matches an instance.
pub const EQV0195: Code = Code::error("EQV0195");
/// A connection of a library cell instance of the gold RTL has another width than its pin.
pub const EQV0196: Code = Code::error("EQV0196");
/// Logic reads or drives an `inout` port of the gold RTL.
pub const EQV0197: Code = Code::error("EQV0197");
/// A connection of an `inout` port or pin is not made of bits of `inout` ports.
pub const EQV0198: Code = Code::error("EQV0198");
/// Two `always` blocks write the same bits of a variable on one clock edge.
pub const EQV0199: Code = Code::warning("EQV0199");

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
                      have several drivers, and only through the three-state rules. \
                      Continuous assignments of one defined constant to the same range are \
                      one driver, with the warning EQV0193 for a variable. The mapping \
                      refuses the design instead of picking a winner. Severity: error.",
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
        summary: "sign of a type missing from the AST JSON",
        explanation: "The slang AST JSON has a predefined integer type (byte, shortint, \
                      int, longint, integer, time), a packed struct or a packed union \
                      without the member `isSigned`, so the mapping cannot tell a signed \
                      type from an unsigned one. It refuses the type instead of using a \
                      default sign. The serializer of the pinned worker writes the \
                      member; run the check with that worker. Severity: error.",
    },
    CodeInfo {
        code: EQV0118,
        summary: "conversion kind missing from the AST JSON",
        explanation: "A conversion of the slang AST JSON widens a value and its operand \
                      and target differ in sign, but the node has no member \
                      `conversionKind`. The extension is by the sign of the target for a \
                      propagated conversion and by the sign of the operand for an \
                      implicit conversion or a cast (IEEE 1800-2023 11.8.2 and 11.8.3, \
                      p. 303), so the mapping cannot choose. Run the check with the \
                      pinned worker, which writes the member. Severity: error.",
    },
    CodeInfo {
        code: EQV0120,
        summary: "bit-count function of a value that may be x",
        explanation: "$countones, $onehot or $onehot0 is applied to a value that the \
                      mapping cannot show to be free of x. IEEE 1800-2023 20.9 (p. 634) \
                      counts the bits that are 1 and ignores x and z, and the model has \
                      no operator that skips an x, so any other result would be more \
                      permissive than the standard. Make the operand defined. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0121,
        summary: "event list not in a supported form",
        explanation: "An always block has an event list that is not one of the forms the \
                      mapping reads: a clock edge with optional asynchronous reset \
                      edges, or a combinational list (`@*` or signals without an edge). Rewrite the block as always_ff, \
                      always_comb or always_latch. Severity: error.",
    },
    CodeInfo {
        code: EQV0122,
        summary: "inferred latch",
        explanation: "A combinational always block assigns a variable on some paths only, \
                      the block is not an always_latch, and the variable is read (an \
                      unread one is dropped, EQV0192). The check refuses the inferred \
                      latch instead of guessing its enable. Assign the variable \
                      on every path or write an always_latch. Severity: error.",
    },
    CodeInfo {
        code: EQV0123,
        summary: "loop bound is not a constant",
        explanation: "A loop of a procedural block has a `repeat` count that is not a constant \
                      after elaboration, or a condition that is not a constant and reads no \
                      variable whose value is known in each iteration, so the mapping cannot \
                      unroll it. Use a constant bound, or test the loop variable in the \
                      condition, start it at a constant and step it outside of any \
                      condition. Severity: error.",
    },
    CodeInfo {
        code: EQV0124,
        summary: "function or task with side effects",
        explanation: "A function or task called from the design has effects that the \
                      mapping does not model: it writes a variable outside its own scope from an \
                      expression or in a block with nonblocking assignments, \
                      it has a `ref` argument or an `output` argument in an expression, it \
                      reads a static variable before it writes it (the variable keeps its \
                      value between calls) or has a static variable with an initial value, \
                      or it blocks on an event or a delay. Rewrite it as a function of its \
                      arguments. Severity: error.",
    },
    CodeInfo {
        code: EQV0125,
        summary: "expression or type nests too deeply",
        explanation: "An expression of the golden design nests deeper than the 512 \
                      levels that the mapping follows on a stack of 2 MiB (a chain of \
                      binary operators `a + b + c ..` is one level), or a type is \
                      made of more than 64 levels of aliases, element types and members. \
                      Split the expression with intermediate signals. Severity: error.",
    },
    CodeInfo {
        code: EQV0126,
        summary: "reset branch with a partial or non-constant assignment",
        explanation: "The reset branch of a clocked block assigns a register bit on some \
                      paths only, or assigns a value that is not a constant. A variable that \
                      a constant drives is a constant, and an input port is one when every \
                      instance of the module connects a constant. The model \
                      resets a register to a constant. The message names what the value \
                      follows. Assign a constant to the register \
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
                      form the mapping does not read, for example a connection of an \
                      array of interfaces whose dimensions are neither those of the port \
                      nor those of the array of instances and the port together (IEEE \
                      1800-2023 23.3.3.5). Use the mapped forms or flatten the interface \
                      into ports. Severity: error.",
    },
    CodeInfo {
        code: EQV0132,
        summary: "streaming operand outside the mapped forms",
        explanation: "A streaming concatenation (IEEE 1800-2023 11.4.14) has a form that the mapping does not read: a `with` range, an \
                      operand of a target that an index known only at run time places, a \
                      target of `<<` whose width the slice size does not divide (tools place \
                      the bits that remain in two ways), an operand with a z bit, a cast to a \
                      type of another size, a compound assignment, or an output argument of a \
                      subroutine. The message names the form. Write the bits with a \
                      concatenation or a loop. Severity: error.",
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
                      read as a three-state driver: a net type other than wire and tri \
                      (tri0, tri1, triand, trior, trireg, wand, wor), a charge strength, \
                      a drive strength that can decide a value (highz0, highz1, or a net \
                      with another driver), a z that passes a conversion that changes the \
                      width, a net of a three-state driver that is converted to a \
                      two-state type, or a conditional that merges a concatenation of drivers with \
                      another value. Use a conditional assignment of z on a wire or tri net. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0135,
        summary: "a size is above the caps of the mapping",
        explanation: "A vector, part select, replication, packed struct, dynamic select \
                      offset, or the count of signals of a module is above the cap of \
                      the mapping: 1048576 bits for a vector, 2^32 signals, and an \
                      offset constant that does not fit the width of the offset \
                      arithmetic. Reduce the size or the bounds. Severity: error.",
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
    CodeInfo {
        code: EQV0139,
        summary: "sizing invariant of slang violated",
        explanation: "A node of the slang AST JSON breaks a sizing rule that slang \
                      guarantees, for example an operand with another width than the \
                      context-determined type of its operator (IEEE 1800-2023 11.8.2, p. \
                      302), or a field outside its aggregate. The file is damaged, comes \
                      from another slang, or the mapping reads the node wrongly. This is \
                      a bug or a damaged input, never a property of a legal design. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0141,
        summary: "top module not found in the AST",
        explanation: "The module named as the top of the golden design is not a top \
                      instance of the slang AST: the name is misspelled, the module is \
                      instantiated by another module, or the compilation did not make it a \
                      top. Name one of the top instances of the compilation. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0142,
        summary: "two ports share one internal symbol",
        explanation: "Two ports of one module are connected to the same internal net or \
                      variable (for example a port list that names one signal twice). The \
                      model pairs a port with one signal, so the mapping refuses the module \
                      instead of choosing one port. Give each port its own signal. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0143,
        summary: "internal error of the hierarchy mapping",
        explanation: "A step of the hierarchy mapping met a state that the mapping itself \
                      should have made impossible, for example a driver registered for a \
                      symbol that is not a signal of the body or after the signal was \
                      joined. This is a bug of the mapping, never a property of a legal \
                      design. Severity: error.",
    },
    CodeInfo {
        code: EQV0144,
        summary: "a module body instantiates itself",
        explanation: "The instances of the golden design form a cycle: a module body is \
                      its own descendant, so the hierarchy cannot be mapped module by \
                      module. slang refuses a recursive instantiation that never ends, so \
                      the file is damaged or comes from another slang. Severity: error.",
    },
    CodeInfo {
        code: EQV0145,
        summary: "a port has no internal symbol in its body",
        explanation: "The internal net or variable that a port names is not a member of \
                      the body that declares the port. The file is damaged or comes from \
                      another slang. Severity: error.",
    },
    CodeInfo {
        code: EQV0146,
        summary: "hierarchy or generate nesting too deep",
        explanation: "The instances of the golden design nest deeper than 256 levels of \
                      modules, or generate blocks nest deeper than 256 levels inside one \
                      body. The mapping follows both on the stack of the thread. Flatten \
                      the generate constructs or the hierarchy. Severity: error.",
    },
    CodeInfo {
        code: EQV0147,
        summary: "a bit is read before the block assigns it",
        explanation: "A combinational block reads a bit of a variable at a point where no \
                      path of the block has assigned the bit yet, and the block assigns the \
                      bit later. The value read is the variable's value from the previous \
                      evaluation, so the block holds state or loops. A nonblocking \
                      assignment takes effect after the block, so any read in the block is \
                      in front of it. Assign the bit before it is read, with a blocking \
                      assignment, or read it from another variable. Severity: error.",
    },
    CodeInfo {
        code: EQV0148,
        summary: "library cell instance connects a pin the library does not list",
        explanation: "The golden design connects a pin by name on an instance of a \
                      library cell, and the Liberty library does not list that pin for \
                      the cell with the direction input or output (a pin that is only \
                      `inout` or `internal` is not listed). The check takes the pin \
                      directions from the library and cannot bind the connection. Fix the \
                      pin name or use the library the design was built for. Severity: error.",
    },
    CodeInfo {
        code: EQV0149,
        summary: "library clock gate instance without its clock, enable or gated clock pin",
        explanation: "The golden design instantiates an integrated clock gate cell of the \
                      Liberty library but does not connect its clock pin, its enable pin \
                      or its gated clock pin, so the check cannot build the clock gate. \
                      Connect the three pins. Severity: error.",
    },
    CodeInfo {
        code: EQV0150,
        summary: "library cell instance connects a pin more than once",
        explanation: "The golden design connects the same pin by name twice on one \
                      instance of a library cell. A port may be connected once (IEEE \
                      1800-2023 23.3.2.2), and the check would have to drop one of the \
                      connections. Remove the repeated connection. Severity: error.",
    },
    CodeInfo {
        code: EQV0152,
        summary: "statements nest too deep",
        explanation: "The statements of a procedural block nest deeper than 256 levels \
                      (begin-end blocks, if and case branches). The mapping follows them on \
                      the stack of the thread. Flatten the block. Severity: error.",
    },
    CodeInfo {
        code: EQV0154,
        summary: "asynchronous reset block not in the supported form",
        explanation: "An always block has a clock edge and a reset edge in its event list, \
                      but its body is not one `if` that tests the reset signal of the \
                      list at the level the edge names. The mapping reads the flip-flop \
                      idiom only: `always_ff @(posedge clk or negedge rst_n) if (!rst_n) \
                      ... else ...`. The reset may be a constant member or bit of a \
                      variable, and the `if` tests that bit; a bit that a run-time index \
                      chooses is refused. Write the body as that single `if`, with the reset \
                      test matching the edge (`negedge` is active low). Severity: error.",
    },
    CodeInfo {
        code: EQV0155,
        summary: "latch not in the clock gate form",
        explanation: "An always_latch block, or an always @* block of the same shape, \
                      describes a latch other than the standard clock gate: a latch \
                      transparent while a signal is low (`if (!c) q = d;`, no else) that \
                      assigns every bit it writes on every path. The mapping accepts no \
                      other latch. Write the clock gate form or a register. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0156,
        summary: "blocking and nonblocking writes to one variable",
        explanation: "A procedural block writes one variable with both a blocking and a \
                      nonblocking assignment. IEEE 1364.1-2002 does not allow this for \
                      synthesis, and the order of the two effects is not defined by a \
                      single rule the mapping can apply. Use one kind for each variable. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0157,
        summary: "constant system function without a constant value",
        explanation: "A call of `$clog2`, `$bits`, `$size`, `$high`, `$low`, `$left` or \
                      `$right` has no constant value in the slang output, for example a \
                      `$clog2` of a variable in a function body. The mapping reads these \
                      functions only as the constant slang evaluated and does not compute \
                      them. Use a constant argument or a parameter. Severity: error.",
    },
    CodeInfo {
        code: EQV0158,
        summary: "assignment pattern not mapped",
        explanation: "An assignment pattern is not a constant and is not of a form the \
                      mapping reads: its target is no struct and no array, it has a type or \
                      index setter, or a `default` setter would have to be widened \
                      although it is no constant, or fills an enum with ones or x. A \
                      default is used whole for a member of \
                      its own type and for a member that is no struct and no array (cut to \
                      the low bits if it is wider, extended if it is a narrower constant) \
                      and applies to the members of any other struct or array member. \
                      Write the members out or give the default the member type. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0159,
        summary: "power with a variable operand other than the base 2 with a variable exponent",
        explanation: "A power `a ** b` (IEEE 1800-2023 11.4.3, Table 11-4, p. 276) has an \
                      operand that the mapping cannot fold to a constant, and it is not \
                      the base 2 with a variable exponent, the only variable power the \
                      mapping builds (as a shift of 1). Make the operands constants, \
                      or write the power as a shift. Severity: error.",
    },
    CodeInfo {
        code: EQV0160,
        summary: "interface port without a modport or without a connection",
        explanation: "A module has an interface port (IEEE 1800-2023 25.5) that names no \
                      modport, either in the port declaration or in the connection, or that \
                      no interface instance is connected to (the top module, or an \
                      unconnected port). Without a modport the mapping does not know which \
                      member signals the module drives and which it reads. Name a modport, \
                      as in `bus_if.sink b`. Severity: error.",
    },
    CodeInfo {
        code: EQV0161,
        summary: "modport member that is not an input or output port",
        explanation: "A modport (IEEE 1800-2023 25.5) used by a module port lists a member \
                      that is an `inout` or `ref` port, an imported or exported subroutine or \
                      a clocking block. The mapping reads a modport as a set of input and \
                      output signals only. Severity: error.",
    },
    CodeInfo {
        code: EQV0162,
        summary: "interface instance form not mapped",
        explanation: "The interface of an instance (IEEE 1800-2023 25.3) has a port that is \
                      not an input: an output, an `inout` or `ref` port, or an interface \
                      port. The mapping reads an interface instance as a set of signals of \
                      the module that instantiates it, and only inputs connect to the signals \
                      of that module. Severity: error.",
    },
    CodeInfo {
        code: EQV0163,
        summary: "repeated interface instance with logic or an initial value",
        explanation: "An interface is instantiated a second time in one module with the \
                      same parameters, and it has a member other than declarations (a \
                      continuous assignment, a procedural block, a subroutine), a net or \
                      variable with an initial value, or a port that is not a net or \
                      variable of its body. The slang output writes the body of such \
                      instances once, so the symbols of the later instance are not in the \
                      file and the mapping declares its signals again from declarations \
                      only. Severity: error.",
    },
    CodeInfo {
        code: EQV0165,
        summary: "modport member that names an expression",
        explanation: "A modport used by a module port has a modport expression (IEEE \
                      1800-2023 25.5.4), as in `modport p(input .a(x[1:0]))`, also where \
                      the expression is a signal under another name (`.a(x)`). The mapping \
                      reads a member of a modport as the net or variable of the interface \
                      that has its name. List the signal itself. Severity: error.",
    },
    CodeInfo {
        code: EQV0164,
        summary: "event list without edges leaves out a signal the body reads",
        explanation: "An always block has an event list of signals without an edge and \
                      its body reads a signal the list does not name. The list does not \
                      change the synthesized netlist (IEEE 1364.1-2002 clause 5.1, p. 6), \
                      so the block is mapped as combinational logic of every value it \
                      reads, as synthesis does. A simulation runs the body only when a \
                      listed signal changes, so it can differ from the synthesized logic \
                      (annex B.4, p. 95). Name every signal the body reads, or write \
                      always_comb. Severity: warning.",
    },
    CodeInfo {
        code: EQV0170,
        summary: "system task that is not ignored",
        explanation: "A procedural block calls a system task that is neither one of the \
                      tasks the mapping ignores (display, write, strobe, monitor and the \
                      file output forms, finish, stop, exit, info, warning, error, fatal, \
                      assertion control, dumping and the simulator control tasks) nor a \
                      function it maps. Such a task reads files, casts, formats into a \
                      variable or writes its arguments, so ignoring it would drop an \
                      effect on the signals. Remove the call. Severity: error.",
    },
    CodeInfo {
        code: EQV0171,
        summary: "side effect in the argument of an ignored system task",
        explanation: "An argument of an ignored system task, such as $display, contains an \
                      assignment, an increment or decrement, or a call of a user \
                      subroutine. Ignoring the call would drop that effect. Move the \
                      effect out of the call. Severity: error.",
    },
    CodeInfo {
        code: EQV0172,
        summary: "unpacked struct with two-state and four-state members",
        explanation: "An unpacked struct has members of two-state and of four-state types. \
                      The mapping holds a struct as one vector with one state kind, so it \
                      cannot keep the two-state members free of x. Use members of one \
                      state kind. Severity: error.",
    },
    CodeInfo {
        code: EQV0173,
        summary: "assertion action block with effects",
        explanation: "The pass or fail branch of an assertion holds a statement other \
                      than an ignored system task. The mapping ignores assertions, and \
                      ignoring an assignment in an action block would leave its target \
                      undriven. Move the statement out of the assertion. Severity: error.",
    },
    CodeInfo {
        code: EQV0174,
        summary: "event control inside an assignment",
        explanation: "An assignment waits for an event inside the statement, as in \
                      q = @(posedge c) d. IEEE 1364.1-2002 ignores delays but not event \
                      controls, and the model has no step for the wait. Write the event \
                      control in front of the block. Severity: error.",
    },
    CodeInfo {
        code: EQV0180,
        summary: "recursive call that no constant bounds",
        explanation: "A function or task calls itself, directly or through other \
                      subroutines, and the recursion is deeper than 32 nested calls. The \
                      mapping inlines each call, so a recursion ends only where the \
                      arguments of the calls are constants that decide the condition \
                      guarding the recursive call. Pass a constant bound, or unroll the \
                      recursion by hand. Severity: error.",
    },
    CodeInfo {
        code: EQV0181,
        summary: "calls nest deeper than the mapping follows",
        explanation: "A chain of calls of different functions and tasks is nested deeper \
                      than the 32 levels the mapping inlines. Flatten the chain. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0182,
        summary: "statement after a return under a condition that may be x",
        explanation: "A statement of a function or task follows a `return` that sits under \
                      a condition the mapping cannot show to be free of x, in a form where \
                      the rest of the body cannot be lowered inside the arm that goes on \
                      (a return in several arms of an `if` that go on, a nested block \
                      under an `if` that goes on only partly, or a `case` with more \
                      statements after it than the mapping repeats in its arms). The value for an x condition would \
                      be wrong. Write the return as an `if` whose other arm goes on, or \
                      make the condition a defined value. Severity: error.",
    },
    CodeInfo {
        code: EQV0183,
        summary: "call inlines too many subroutine bodies",
        explanation: "One call of a function or task, with the calls in its body and in \
                      theirs, inlines more than 65536 subroutine bodies, for example a \
                      recursion that branches twice at each level. Reduce the recursion \
                      or compute the value with a loop. Severity: error.",
    },
    CodeInfo {
        code: EQV0190,
        summary: "unread variable with a non-constant initial value dropped",
        explanation: "A module-scope variable has an initial value that is not a constant \
                      and nothing in the module reads the variable. The initial value is \
                      evaluated once at time zero (IEEE 1800-2023 6.8) and no output depends \
                      on it, so the mapping drops the variable. Severity: note.",
    },
    CodeInfo {
        code: EQV0191,
        summary: "variable with a non-constant initial value is read",
        explanation: "A module-scope variable has an initial value that is not a constant \
                      and the module reads the variable. The value at time zero depends on \
                      the signals at that time, which hardware does not have. Give the \
                      variable a constant initial value, or assign it with a continuous \
                      assignment or a procedural block. Severity: error.",
    },
    CodeInfo {
        code: EQV0195,
        summary: "instance of a black-box module without one matching entry",
        explanation: "The `black_boxes` of `equiv.netlist` or `equiv.frontend` name the definition \
                      of an instance of the gold RTL, but not exactly one entry matches its parameters. An entry \
                      matches when it lists every parameter of the module outside `ignore`, \
                      with the value slang gives, and no parameter the module lacks. The value \
                      of a type parameter is the type as slang prints it, such as `logic[7:0]` \
                      or `pkg::cfg_t`; one whose type is a `struct` or an `enum` written in \
                      place, or an unpacked type, can only be in `ignore`. The \
                      message names the instance and lists its parameter values. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0196,
        summary: "connection width differs from the pin of a library cell",
        explanation: "An instance of the gold RTL that stands for a library cell (an instance \
                      of a module without a definition, or of a black-box module) connects a \
                      pin or bus to an expression of another width than the pin or bus has in \
                      the Liberty library. The mapping does not extend or truncate. The \
                      message names the instance, the pin and both widths. Severity: error.",
    },
    CodeInfo {
        code: EQV0197,
        summary: "logic on an inout port",
        explanation: "An expression of the gold RTL reads or drives an `inout` port of its \
                      module: a continuous assignment, a procedural block, an input of an \
                      instance of a module or an output of one. An `inout` port is a wire: it \
                      joins `inout` ports of modules and `inout` pins of library cells, the \
                      output pin of a library cell drives it and the input pins of library \
                      cells read it (the attach model of FIRRTL). Anything else makes the \
                      port a tri-state bus, which the mapping does not read. The message \
                      names the port. Severity: error.",
    },
    CodeInfo {
        code: EQV0184,
        summary: "instantiated module has no body",
        explanation: "A module of the golden design that is instantiated declares an `output` port \
                      and has nothing that could drive it: no assignment, procedure, instance or \
                      subroutine, and no variable or net with a value of its own. It stands for a \
                      library cell or a macro that nothing binds. Its outputs would be nets without \
                      a driver, which read as x, so the check would accept any value for the \
                      logic behind them. The message names the module. Bind it to a cell of the \
                      Liberty library with an entry of `black_boxes`, or give it a body. A module \
                      without an output is no error. Severity: error.",
    },
    CodeInfo {
        code: EQV0198,
        summary: "inout connection not made of inout ports",
        explanation: "An `inout` port of an instance, or an `inout` pin of a library cell, is \
                      connected to an expression that is not made of bits of `inout` ports \
                      of the module (a local net, a variable, a constant), or a pin of a \
                      library cell that reads or drives a wire is connected to wire bits and \
                      to other bits. The mapping reads a wire only through `inout` ports. \
                      The message names the instance and the pin or port. Severity: error.",
    },
    CodeInfo {
        code: EQV0192,
        summary: "unread variable with an incomplete assignment dropped",
        explanation: "A combinational always block assigns a variable on some paths only, \
                      which would infer a latch, but nothing reads the variable: no output \
                      port, no instance input and no register, latch or clock gate that \
                      one of those reads depends on it, once the constant conditions are \
                      folded. Logic nothing observes has no effect, so the mapping drops \
                      the variable. A read variable is refused with EQV0122. Severity: note.",
    },
    CodeInfo {
        code: EQV0193,
        summary: "continuous assignments of one constant to the same bits of a variable merged",
        explanation: "Two or more continuous assignments drive the same bits of one \
                      variable with the same defined constant, such as `assign a = '0;` in \
                      every iteration of a generate loop. IEEE 1800-2023 6.5 forbids \
                      multiple continuous assignments to a variable. The mapping merges \
                      them into one driver of the constant, which gives the value that \
                      every one of them gives; synthesis merges them by the same rule \
                      (RTL0265). Every driver must write the same range with the same \
                      constant: a constant with an x or z bit, another constant, a value \
                      that is not a constant, a range that only overlaps another, a \
                      procedural driver and an instance output stay \
                      EQV0112. A net may have several drivers (6.6.1), so it has no warning. The message names the module, the variable, the bits, the \
                      constant and every driver with its position and generate scope. \
                      Drive the bits from one assignment. Severity: warning.",
    },
    CodeInfo {
        code: EQV0199,
        summary: "two always blocks write the same bits of a variable on one clock edge",
        explanation: "Two plain `always` blocks with the same clock edge as their event \
                      control have nonblocking assignments to the same bits of a variable, such \
                      as two write ports of a memory. IEEE 1800-2023 does not say which update \
                      comes last (4.7, 10.4.2 example 5). In the check a bit that both blocks \
                      write has their common value, and is x where the values differ, so the \
                      implementation may have either value there. A bit that one of them writes \
                      has its value. The message names the module, the two blocks, the bits and the \
                      variable. Write the variable from one block, which fixes the order. Severity: \
                      warning.",
    },
];
