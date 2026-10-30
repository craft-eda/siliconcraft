//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A node still has users.
pub const BIT0001: Code = Code::error("BIT0001");
/// The node limit is reached.
pub const BIT0002: Code = Code::error("BIT0002");
/// Node 0, the constant, cannot be removed.
pub const BIT0003: Code = Code::error("BIT0003");
/// A node is listed twice in a removal.
pub const BIT0004: Code = Code::error("BIT0004");
/// A node of this kind cannot be removed.
pub const BIT0005: Code = Code::error("BIT0005");
/// A fanin is not valid.
pub const BIT0101: Code = Code::error("BIT0101");
/// An operand is not sorted, or another kind has a stray value.
pub const BIT0102: Code = Code::error("BIT0102");
/// A loop through logic.
pub const BIT0103: Code = Code::error("BIT0103");
/// A port is not valid.
pub const BIT0104: Code = Code::error("BIT0104");
/// A sequential row is not valid.
pub const BIT0105: Code = Code::error("BIT0105");
/// A cell does not have the pin counts of its kind.
pub const BIT0106: Code = Code::error("BIT0106");
/// An instance does not match its module.
pub const BIT0107: Code = Code::error("BIT0107");
/// A region tag is not valid.
pub const BIT0108: Code = Code::error("BIT0108");
/// Cell or instance outputs are not in place.
pub const BIT0109: Code = Code::error("BIT0109");
/// A tri-state row and its port disagree.
pub const BIT0110: Code = Code::error("BIT0110");
/// The hierarchy is recursive.
pub const BIT0111: Code = Code::error("BIT0111");
/// A module with a tri-state port is instantiated.
pub const BIT0112: Code = Code::error("BIT0112");
/// The node table is not valid.
pub const BIT0113: Code = Code::error("BIT0113");

/// The AIGER header is not valid.
pub const BIT0201: Code = Code::error("BIT0201");
/// A count exceeds the input.
pub const BIT0202: Code = Code::error("BIT0202");
/// A literal is not valid.
pub const BIT0203: Code = Code::error("BIT0203");
/// A variable is defined twice.
pub const BIT0204: Code = Code::error("BIT0204");
/// A literal is used but not defined.
pub const BIT0205: Code = Code::error("BIT0205");
/// A combinational cycle among ANDs.
pub const BIT0206: Code = Code::error("BIT0206");
/// A latch reset is not valid.
pub const BIT0207: Code = Code::error("BIT0207");
/// A binary AND encoding is not valid.
pub const BIT0208: Code = Code::error("BIT0208");
/// A symbol is not valid.
pub const BIT0209: Code = Code::error("BIT0209");
/// The input ends early.
pub const BIT0210: Code = Code::error("BIT0210");
/// A name is not UTF-8.
pub const BIT0211: Code = Code::error("BIT0211");
/// A line is not in the required form.
pub const BIT0212: Code = Code::error("BIT0212");
/// Implicit inputs are above the reader limit.
pub const BIT0213: Code = Code::error("BIT0213");
/// The input is too large to address.
pub const BIT0214: Code = Code::error("BIT0214");
/// The AIG is not in binary order.
pub const BIT0301: Code = Code::error("BIT0301");
/// The circuit cannot be converted.
pub const BIT0302: Code = Code::error("BIT0302");
/// Ports are named by position.
pub const BIT0303: Code = Code::note("BIT0303");
/// A symbol cannot be written.
pub const BIT0304: Code = Code::error("BIT0304");
/// The comment cannot be written.
pub const BIT0305: Code = Code::error("BIT0305");

/// The returned job does not match the exported one.
pub const BIT0401: Code = Code::error("BIT0401");
/// Fixed cell pin rows do not match the cell.
pub const BIT0402: Code = Code::error("BIT0402");
/// A sequential element name is missing or repeated.
pub const BIT0403: Code = Code::error("BIT0403");
/// A fixed cell or instance name is missing or repeated.
pub const BIT0404: Code = Code::error("BIT0404");
/// A fixed cell uses a master pin twice.
pub const BIT0405: Code = Code::error("BIT0405");
/// A job cannot be exported.
pub const BIT0406: Code = Code::error("BIT0406");

/// The text form does not follow the grammar.
pub const BIT0601: Code = Code::error("BIT0601");
/// A name in the text form is not defined.
pub const BIT0602: Code = Code::error("BIT0602");
/// A name in the text form is defined twice.
pub const BIT0603: Code = Code::error("BIT0603");
/// The header of the text form is missing or not supported.
pub const BIT0604: Code = Code::error("BIT0604");
/// The text is over the size limit.
pub const BIT0605: Code = Code::error("BIT0605");
/// A region is declared in the text form and no line uses it.
pub const BIT0606: Code = Code::error("BIT0606");
/// A master pin in the text form is above 65535.
pub const BIT0607: Code = Code::error("BIT0607");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BIT0001,
        summary: "node still has users",
        explanation: "A node cannot be removed while a live node, sequential element, cell, \
                      instance, output port or tri-state port node reads it. Replace its uses \
                      first. Severity: error.",
    },
    CodeInfo {
        code: BIT0002,
        summary: "node limit reached",
        explanation: "A Bit IR holds at most 2^31 - 1 nodes, so that a literal never equals \
                      the absent value. Split the design into modules. Severity: error.",
    },
    CodeInfo {
        code: BIT0003,
        summary: "constant node cannot be removed",
        explanation: "Node 0 is the constant 0 and every module may use it. Severity: error.",
    },
    CodeInfo {
        code: BIT0004,
        summary: "node listed twice in a removal",
        explanation: "`BitIr::kill_nodes` takes a set of nodes, and a node appears twice in the \
                      list. The list is a set: list each node once. Nothing is changed. \
                      Severity: error.",
    },
    CodeInfo {
        code: BIT0005,
        summary: "node kind cannot be removed",
        explanation: "`BitIr::kill_nodes` removes `and`, `xor`, `dff`, `latch` and `clock_gate` \
                      nodes. The list has an `input`, `cell_out` or `inst_out` node: an input \
                      belongs to its port, and the outputs of a cell or an instance go with \
                      `kill_cell` and `kill_inst`. `BitIr::kill_node` refuses the same nodes. Nothing is changed. Severity: error.",
    },
    CodeInfo {
        code: BIT0101,
        summary: "fanin not valid",
        explanation: "A literal names a node that does not exist, is dead, or belongs to \
                      another module. Only node 0 may be used in any module. Severity: error.",
    },
    CodeInfo {
        code: BIT0102,
        summary: "operands or values not valid",
        explanation: "The operands of an `and` and of an `xor` are sorted by literal; an `xor` may store complemented operands. An input and a sequential node store the second value 0. No other kind has a literal fanin. Severity: error.",
    },
    CodeInfo {
        code: BIT0103,
        summary: "loop through logic",
        explanation: "Every cycle must pass through a flop, a latch, or the enable or test enable of a clock gate. A cell reads all its inputs into all its outputs. An instance reads by the summary of its callee: an output reads the inputs it reaches through logic. Severity: error.",
    },
    CodeInfo {
        code: BIT0104,
        summary: "port not valid",
        explanation: "A port names a live module and a string of the pool. The bits of one name are unique and ascending in port order, for inputs and outputs apart. An input port is driven by the uncomplemented input node that names the port back. An output port is driven by a valid literal. Severity: error.",
    },
    CodeInfo {
        code: BIT0105,
        summary: "sequential row not valid",
        explanation: "A sequential row and its node name each other and agree on the kind. A flop has a clock and data, a latch an enable and data, a clock gate a clock, an enable and a test enable. Unused slots are absent and the flags match the controls. Severity: error.",
    },
    CodeInfo {
        code: BIT0106,
        summary: "cell shape not valid",
        explanation: "A cell node other than a fixed cell needs the input and output pin counts of its \
                      kind: 3 inputs and 2 outputs for a full adder, 2 and 2 for a half adder, 5 \
                      and 3 for a 4:2 compressor, and its stored output count \
                      (`bit.cells.n_out`) is the one of its kind. Every cell, fixed or not, has \
                      one live output node for each of its output pins. A fixed cell is added \
                      by `fixed_cell`, not `cell`. Severity: error.",
    },
    CodeInfo {
        code: BIT0107,
        summary: "instance does not match its module",
        explanation: "An instance needs a live callee module, one input per input port of the \
                      callee and one live output node per output port of the callee, and \
                      the output nodes of a dead instance are dead. A module with a live \
                      instance takes no new input or output port. Severity: error.",
    },
    CodeInfo {
        code: BIT0108,
        summary: "region tag not valid",
        explanation: "A tag on any node or cell row, live or dead, names a region of the table. A tag on a live row names a live region, and all live rows of one region are in one module. Severity: error.",
    },
    CodeInfo {
        code: BIT0109,
        summary: "cell or instance outputs not in place",
        explanation: "The output nodes of a cell or instance have consecutive IDs in pin or port order, and are in the module of their row. Severity: error.",
    },
    CodeInfo {
        code: BIT0110,
        summary: "tri-state row and port disagree",
        explanation: "Each tri-state output port names a live tri-state row of its module, and each live row is named by exactly one port. Severity: error.",
    },
    CodeInfo {
        code: BIT0111,
        summary: "recursive hierarchy",
        explanation: "A module cannot instantiate itself, directly or through other modules. Severity: error.",
    },
    CodeInfo {
        code: BIT0112,
        summary: "tri-state module instantiated",
        explanation: "A module with a tri-state output port is a top-level module and cannot be instantiated, because an instance has no tri-state output. A module with a live instance takes no tri-state port. Severity: error.",
    },
    CodeInfo {
        code: BIT0113,
        summary: "node table not valid",
        explanation: "Node 0 is the live constant 0 with fanin 0, no tag and no module. No other node is a constant. Every other live node is in a live module. Severity: error.",
    },
    CodeInfo {
        code: BIT0201,
        summary: "header not valid",
        explanation: "The first line is not `aag` or `aig` followed by 5 to 9 numbers in decimal form, single spaces and a line feed, or `M` is above (2^32 - 2) / 2 so that the literal `2M + 1` would not fit 32 bits, or the file has the binary form and `M` is not `I + L + A`. Severity: error.",
    },
    CodeInfo {
        code: BIT0202,
        summary: "count exceeds the input",
        explanation: "The header declares more inputs, latches, outputs, properties or gates than the bytes after it can hold, so the reader stops before it allocates by the count. Severity: error.",
    },
    CodeInfo {
        code: BIT0203,
        summary: "literal not valid",
        explanation: "A literal is above 2M + 1, or an input, latch or AND definition is odd or 0. Severity: error.",
    },
    CodeInfo {
        code: BIT0204,
        summary: "variable defined twice",
        explanation: "An input, a latch output and an AND output each define one variable, and no variable is defined by two of them. Severity: error.",
    },
    CodeInfo {
        code: BIT0205,
        summary: "literal used but not defined",
        explanation: "An output, next state, property, fairness or AND operand literal names a variable that no input, latch or AND defines. The constants 0 and 1 need no definition. Severity: error.",
    },
    CodeInfo {
        code: BIT0206,
        summary: "combinational cycle",
        explanation: "An AND depends on its own output through other ANDs. The check follows ANDs only, and a latch cuts the dependency. Severity: error.",
    },
    CodeInfo {
        code: BIT0207,
        summary: "latch reset not valid",
        explanation: "The optional third field of an ASCII latch line, or the second field of a binary one, is `0`, `1` or the literal of the latch itself, which means uninitialised. Severity: error.",
    },
    CodeInfo {
        code: BIT0208,
        summary: "binary AND encoding not valid",
        explanation: "A delta is not a canonical 7-bit varint of at most 5 bytes that fits 32 bits, `delta0` is 0, or a delta takes an operand below 0. Severity: error.",
    },
    CodeInfo {
        code: BIT0209,
        summary: "symbol not valid",
        explanation: "A symbol line is not `[ilobcjf]<pos> <name>` with a position below the number of items of that kind, an empty name, or a second symbol for the same kind and position. Severity: error.",
    },
    CodeInfo {
        code: BIT0210,
        summary: "input ends early",
        explanation: "The input ends inside a line, a section or a binary delta. Severity: error.",
    },
    CodeInfo {
        code: BIT0211,
        summary: "name is not UTF-8",
        explanation: "The name of a symbol holds bytes that are not UTF-8. Severity: error.",
    },
    CodeInfo {
        code: BIT0212,
        summary: "line form not valid",
        explanation: "A line holds a carriage return at its end, an empty or repeated space, a leading zero, a character that is not a digit, or the wrong number of fields for its section. Severity: error.",
    },
    CodeInfo {
        code: BIT0213,
        summary: "implicit inputs above the reader limit",
        explanation: "The binary form lists no input, so the reader holds one entry per declared input without reading a byte for it. It accepts at most 8 per byte of the file plus 1024, to bound its memory. A file above the limit may be valid. Severity: error.",
    },
    CodeInfo {
        code: BIT0214,
        summary: "input too large to address",
        explanation: "A span holds 32-bit byte offsets, so the reader refuses an input of more than 2^32 - 1 bytes. Severity: error.",
    },
    CodeInfo {
        code: BIT0301,
        summary: "AIG not in binary order",
        explanation: "The binary form lists no input and no latch literals and no left side of an AND, so the numbering must be inputs, then latches, then ANDs in order, with `lhs > rhs0 >= rhs1`. Call `reencode` first. Severity: error.",
    },
    CodeInfo {
        code: BIT0302,
        summary: "circuit not convertible",
        explanation: "The conversion to an AIG takes a module of inputs, outputs, `and` and `xor` nodes. The conversion to a module takes an AIG with no latch, bad state, constraint, justice or fairness item and no two inputs or two outputs with the same name and bit. A port name must be a symbol name. Severity: error.",
    },
    CodeInfo {
        code: BIT0303,
        summary: "ports named by position",
        explanation: "An input or output without a symbol is named `i<k>` or `o<k>` with its position `k`. The note counts them. Severity: note.",
    },
    CodeInfo {
        code: BIT0304,
        summary: "symbol cannot be written",
        explanation: "A symbol cannot be written when its name is empty or has a line feed or a carriage return, when its position is not below the count of its kind, or when another symbol has the same kind and position, because the file cannot hold it. Severity: error.",
    },
    CodeInfo {
        code: BIT0305,
        summary: "comment cannot be written",
        explanation: "A non-empty comment section must end with a line feed, as the reader requires, so the writer refuses a comment that does not and never writes a file the reader would reject. Severity: error.",
    },
    CodeInfo {
        code: BIT0401,
        summary: "returned job shape does not match",
        explanation: "A job is spliced back only when the returned AIG has as many inputs and outputs as the job lists, no latch, bad state, constraint, justice or fairness item, no cycle among its ANDs and every literal it uses defined, and when it returns, for an output literal that is a cut point, that very literal, because the splice connects its inputs and outputs to the job's by position and never rewires a cut point. Severity: error.",
    },
    CodeInfo {
        code: BIT0402,
        summary: "fixed cell pin rows do not match",
        explanation: "A fixed cell owns one master pin row for each of its input literals and one for each of its output pins (`bit.cells.n_out`), in that order, and the rows of all fixed cells fill `bit.cell_pins.master_pin` in cell order, with no gap and no row left over. The verifier reports a row range that does not start where the one before it ends or that is past the pool, and a pool with rows left over. Severity: error.",
    },
    CodeInfo {
        code: BIT0403,
        summary: "element name missing or repeated",
        explanation: "Every live `dff`, `latch` and `clock_gate` has a non-empty name, and no two live elements of one module have the same name. Passes pair elements across circuits by name. Severity: error.",
    },
    CodeInfo {
        code: BIT0404,
        summary: "fixed cell or instance name missing or repeated",
        explanation: "Every live fixed cell and every live instance has a non-empty name, and no two of them in one module have the same name, because they share one namespace in the netlist and passes pair their pins by name. Severity: error.",
    },
    CodeInfo {
        code: BIT0405,
        summary: "master pin used twice",
        explanation: "The inputs and outputs of a fixed cell are pins of one master, so the master pin indexes of its inputs and outputs are all different. Severity: error.",
    },
    CodeInfo {
        code: BIT0406,
        summary: "job cannot be exported",
        explanation: "A job is exported, and spliced, only when its module is live, each input literal is a live node of that module and no two input literals share a node, each output literal is the constant or a live node of that module, no input literal reads an output literal through logic (the splice would make a loop), and the logic from the output literals down to the input literals holds only `and` and `xor` nodes of the module with no loop. A source of the logic that is not an input of the job (a module input, a sequential element, a cell or an instance output) cannot be exported. Severity: error.",
    },
    CodeInfo {
        code: BIT0601,
        summary: "syntax error in the text form",
        explanation: "The text does not follow the grammar of the Bit IR text form: a stray character, a missing token, a bad string escape, a bad number, a node result that is not the next number in the module, a line whose result count does not fit its kind, any deviation from the canonical spacing, or a blank line. The span marks the token. Severity: error.",
    },
    CodeInfo {
        code: BIT0602,
        summary: "name in the text form not defined",
        explanation: "A literal names a node that no line of its module defines, an instance names a module that the text does not define, or a line carries a region tag that no `dp_region` line declares. The span marks the name. Severity: error.",
    },
    CodeInfo {
        code: BIT0603,
        summary: "name in the text form defined twice",
        explanation: "Two `module` lines have the same name, or two `dp_region` lines have the same number. The span marks the second definition. Severity: error.",
    },
    CodeInfo {
        code: BIT0604,
        summary: "text header missing or not supported",
        explanation: "The text starts with `sc.bit 1`, and the first line is missing or names another format or version. Severity: error.",
    },
    CodeInfo {
        code: BIT0605,
        summary: "text over the size limit",
        explanation: "The text has more than `MAX_TEXT_BYTES` (2^32 - 2) bytes. Severity: error.",
    },
    CodeInfo {
        code: BIT0606,
        summary: "region declared and unused",
        explanation: "A `dp_region` line declares a region that no node or cell line tags. The printer lists only used regions, so only such a text parses back to itself. Severity: error.",
    },
    CodeInfo {
        code: BIT0607,
        summary: "master pin above the limit",
        explanation: "A master pin of a fixed cell in the text form is above 65535, the largest index that the cell rows hold. The span marks the number. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn bit_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("BIT"));
            assert!(seen.insert(c.code.as_str().to_owned()));
            assert_ne!(c.summary, "");
            assert!(c.explanation.contains("Severity: "));
            let want = if c.code == super::BIT0303 {
                "Severity: note."
            } else {
                "Severity: error."
            };
            assert!(
                c.explanation.trim_end().ends_with(want),
                "{}: {}",
                c.code.as_str(),
                c.explanation
            );
            assert_eq!(c.explanation.matches("Severity: ").count(), 1);
        }
    }
}
