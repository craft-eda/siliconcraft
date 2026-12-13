//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

// The AIGER codes live in `sc-aiger`; these paths stay as they were.
pub use sc_aiger::codes::{
    BIT0201, BIT0202, BIT0203, BIT0204, BIT0205, BIT0206, BIT0207, BIT0208, BIT0209, BIT0210,
    BIT0211, BIT0212, BIT0213, BIT0214, BIT0301, BIT0304, BIT0305,
};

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
/// A cell or instance on a wire cannot be removed.
pub const BIT0006: Code = Code::error("BIT0006");
/// A pass needs a session with an empty gate table.
pub const BIT0007: Code = Code::error("BIT0007");
/// A scratch session cannot be committed.
pub const BIT0008: Code = Code::error("BIT0008");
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
/// A placeholder is in a module that existed before the mark.
pub const BIT0114: Code = Code::error("BIT0114");
/// An origin is not a scope of its module.
pub const BIT0115: Code = Code::error("BIT0115");
/// A member of a wire names something that is not there.
pub const BIT0116: Code = Code::error("BIT0116");
/// A wire is read or driven by logic.
pub const BIT0117: Code = Code::error("BIT0117");
/// A wire has more than one driver.
pub const BIT0118: Code = Code::error("BIT0118");
/// An `inout` port bit is on no wire.
pub const BIT0119: Code = Code::error("BIT0119");
/// A member is on two wires.
pub const BIT0120: Code = Code::error("BIT0120");
/// A load has a value from the graph.
pub const BIT0121: Code = Code::error("BIT0121");
/// A flop edit names an element that is not a flop.
pub const BIT0122: Code = Code::error("BIT0122");
/// A boundary literal of an arithmetic region is not valid.
pub const BIT0123: Code = Code::error("BIT0123");
/// An arithmetic region with boundary literals is not a live region.
pub const BIT0124: Code = Code::error("BIT0124");
/// A mark was taken before a compaction of the value.
pub const BIT0125: Code = Code::error("BIT0125");
/// A role of an arithmetic region is on a row that a compaction would drop.
pub const BIT0126: Code = Code::error("BIT0126");
/// A wire is driven by a row that a compaction would drop.
pub const BIT0127: Code = Code::error("BIT0127");
/// A possible loop through logic across a fixed cell whose output lacks function and timing arcs.
pub const BIT0128: Code = Code::warning("BIT0128");
/// A boundary pin cell row names no live fixed cell, or a scope that is not the scope of the cell.
pub const BIT0129: Code = Code::error("BIT0129");

/// The circuit cannot be converted.
pub const BIT0302: Code = Code::error("BIT0302");
/// Ports are named by position.
pub const BIT0303: Code = Code::note("BIT0303");

// `BIT0401` (the job returned by a worker does not match the exported one) is retired and never
// reused: no splice of a job exists.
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
        code: BIT0006,
        summary: "cell or instance on a wire cannot be removed",
        explanation: "`BitIr::kill_cell` and `BitIr::kill_inst` refuse a cell or an instance that is a member of a wire: as an `inout` pin, a load, or the owner of the output that drives the wire. Removing it would take a member off the wire without a word. Take it off the wire first. Nothing is changed. Severity: error.",
    },
    CodeInfo {
        code: BIT0007,
        summary: "session table is not empty",
        explanation: "A pass that fills the table of gates of a session (the structural hashing of \
                      `sc-logic`) needs the empty table that `BitBody::open_counts` reserved, and \
                      the table of this session already holds keys: the pass ran on it before, or \
                      the session was edited. Open a new session. Nothing is changed. Severity: error.",
    },
    CodeInfo {
        code: BIT0008,
        summary: "scratch session cannot be committed",
        explanation: "A session opened as a scratch session (`BitBody::set_scratch`) keeps no \
                      record of its edits for a write-back: the logic optimisation of one job runs \
                      the script in it and reads the answer from the network, never from the IR. \
                      Commit or a batch (`BitBody::apply`) on it is refused and nothing is \
                      written. Open a normal session to write a result back. Severity: error.",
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
        explanation: "Every cycle must pass through a flop, a latch, or the enable or test enable of a clock gate. A cell reads all its inputs into all its outputs, except a fixed cell checked with its library view (`verify_with`), whose output reads the inputs that the view gives it (bidirectional pins cut instance self-paths, and an unfunctioned output with no timing arcs cuts the definite loop check and emits `BIT0128` if a cycle crosses it). An instance reads by the summary of its callee: an output reads the inputs it reaches through logic. The message names the node, the module and the nodes of the loop in order, each reading the next and the first again at the end (at most eight are listed): a gate by id and kind, a source by its name, as a cell output, an instance output, a register or an input. Severity: error.",
    },
    CodeInfo {
        code: BIT0104,
        summary: "port not valid",
        explanation: "A port names a module that exists and a string of the pool (the ports of a dead module, such as one retired by `merge_equal`, are not checked). The bits of one name are unique and ascending in port order, for inputs and outputs apart. An input port is driven by the uncomplemented input node that names the port back. An output port is driven by a valid literal. The vector mark of a port is on bit 0 of a name that has no other bit. Severity: error.",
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
        explanation: "Each tri-state output port names a live tri-state row of its module, and each live row is named by exactly one port. The ports of a dead module are not checked. Severity: error.",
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
        code: BIT0114,
        summary: "placeholder before the mark",
        explanation: "`resolve_placeholders_since` reads only the rows added since its mark, so a placeholder must be in a module that was added after the mark. A placeholder in an older module may be read by rows before the mark, which the scan would skip. Severity: error.",
    },
    CodeInfo {
        code: BIT0115,
        summary: "origin not a scope of its module",
        explanation: "The origin of a node, cell or instance is the RTL scope it comes from: a row below the scope count of its module (`bit.modules.scopes`, at least 1; scope 0 is the module itself). Node 0 has origin 0, a cell or instance output has the origin of its row, and a scope count is never below 1 or below an origin in use. Severity: error.",
    },
    CodeInfo {
        code: BIT0116,
        summary: "wire member names something that is not there",
        explanation: "A member of a wire is an `inout` port bit of the module, an `inout` pin of a fixed cell (a master pin that is no input or output of the cell) or of an instance (an `inout` port bit of its callee), the `cell_out` or `inst_out` node that drives the wire, or an input of a fixed cell (a load). Each must be live and in the module of the wire, and a wire has at least one member. A wire names a module that exists; the wires of a dead module are not checked. The message names the wire and the member. Severity: error.",
    },
    CodeInfo {
        code: BIT0117,
        summary: "wire read or driven by logic",
        explanation: "The output node of a cell or instance that drives a wire is also read by a node, a cell, an instance or an output port. A bit is in the graph or on a wire, never in both, so no logic reads a pad wire. Remove the read, or take the output off the wire. The message names the wire and the reader. Severity: error.",
    },
    CodeInfo {
        code: BIT0118,
        summary: "wire has more than one driver",
        explanation: "A wire has more than one member that is the output of a cell or instance. A wire has at most one driver; its other members are `inout` ports of the module and `inout` pins, which only connect, and loads, which only read. The message names the wire and the drivers. Severity: error.",
    },
    CodeInfo {
        code: BIT0119,
        summary: "inout port bit on no wire",
        explanation: "An `inout` port bit of a module is a member of no wire. An `inout` port has no value in the graph, so a bit that is on no wire connects to nothing. Put it on a wire of its own when nothing else uses it. The message names the port bit. Severity: error.",
    },
    CodeInfo {
        code: BIT0120,
        summary: "member on two wires",
        explanation: "A port bit, pin, driver or load is a member of two wires, or twice of one. A bit is on one wire. The message names the two wires. Severity: error.",
    },
    CodeInfo {
        code: BIT0121,
        summary: "load has a value from the graph",
        explanation: "A member of a wire is an input of a fixed cell (a load) and the literal on that input is not the constant 0. The bits of a load come from the wire, not from the graph, so its input is a placeholder that no logic fills; a node there would put the bit in the graph and on the wire. The message names the wire and the cell. Severity: error.",
    },
    CodeInfo {
        code: BIT0122,
        summary: "a flop edit names an element that is not a flop",
        explanation: "An edit of the clock, the enable or the synchronous control of flops names a latch or a clock gate. Only a `dff` has a clock, an enable and a synchronous control of its own to set. The message names the element and its kind. Nothing is changed. Severity: error.",
    },
    CodeInfo {
        code: BIT0123,
        summary: "boundary literal of an arithmetic region not valid",
        explanation: "A role literal of an arithmetic region (an operand bit, the carry-in, a sum bit, the carry-out, or a bit of an operand or factor of an addend, `FuseA` and `FuseB`) names a node of another module or a node that does not exist. A role literal is a signal of the module of its region. The message names the region, the role and the literal. Severity: error.",
    },
    CodeInfo {
        code: BIT0124,
        summary: "boundary literals on a region that is not live",
        explanation: "A module has boundary literals (roles) for a datapath region that the region table does not have or that is dissolved or merged. The roles of a dissolved region go with it. The message names the region and the module. Severity: error.",
    },
    CodeInfo {
        code: BIT0125,
        summary: "mark from before a compaction",
        explanation: "A mark holds the row counts of every table at one moment, and `resolve_placeholders_since` reads only the rows after it. A compaction of a module drops and renumbers rows, so a mark taken before one names rows that are no longer where it says. Take the mark again after the compaction. Severity: error.",
    },
    CodeInfo {
        code: BIT0126,
        summary: "role on a row that a compaction would drop",
        explanation: "The compaction of a module drops its dead rows. A role of an arithmetic region on a dead row goes with the row only when it is an output of the region (a sum bit, the carry-out, a data bit or a row select of an array read); a role on an operand, a carry-in or a factor means the region lost an input, and the caller finds and dissolves such a region (`lost_regions`) before it compacts. The message names the role and the region, and nothing is written. Severity: error.",
    },
    CodeInfo {
        code: BIT0127,
        summary: "wire driven by a row that a compaction would drop",
        explanation: "A wire names the output node of a cell or an instance that drives it, and a pass cannot kill such a node. A compaction that finds the node dead has found a value that is not valid, and writes nothing. The message names the row. Severity: error.",
    },
    CodeInfo {
        code: BIT0128,
        summary: "possible loop through logic across fixed cell without arcs",
        explanation: "A cycle in the graph passes through an output of a fixed cell whose Liberty view gives neither a `function` nor any timing arcs (`NoArcs`), or through an instance whose callee summary reaches such an output. The cell may break the cycle internally or have a combinational path; without function or arc data the verifier cannot decide, so the flat copy cuts at the uncharacterized output and warns instead of rejecting the design. The message names the node, the module and the cycle path. Severity: warning.",
    },
    CodeInfo {
        code: BIT0129,
        summary: "a boundary pin cell row names no live fixed cell or a scope that is not the scope of the cell",
        explanation: "The table of the boundary pin cells (the buffers that the inline of flat synthesis puts on the port bits of scopes that a constraint names) is keyed by the name of the cell. A row has no live fixed cell of that name, or its scope is not the scope (the origin) of the cell, which stands in a scope of its module. The message names the port bit. Nothing but a pass that removes or renames such a cell makes this. Severity: error.",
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

    /// The AIGER codes keep their paths in `sc-bit`, at the root and in `codes`.
    #[test]
    fn aiger_codes_keep_their_sc_bit_paths() {
        let root = [
            crate::BIT0201,
            crate::BIT0202,
            crate::BIT0203,
            crate::BIT0204,
            crate::BIT0205,
            crate::BIT0206,
            crate::BIT0207,
            crate::BIT0208,
            crate::BIT0209,
            crate::BIT0210,
            crate::BIT0211,
            crate::BIT0212,
            crate::BIT0213,
            crate::BIT0214,
            crate::BIT0301,
            crate::BIT0304,
            crate::BIT0305,
        ];
        let module = [
            super::BIT0201,
            super::BIT0214,
            super::BIT0301,
            super::BIT0304,
            super::BIT0305,
        ];
        assert_eq!(root[0].as_str(), "BIT0201");
        assert_eq!(root[13].as_str(), "BIT0214");
        assert_eq!(root[16].as_str(), "BIT0305");
        assert_eq!(module[2].as_str(), "BIT0301");
        for (c, want) in module
            .iter()
            .zip(["BIT0201", "BIT0214", "BIT0301", "BIT0304", "BIT0305"])
        {
            assert_eq!(c.as_str(), want);
        }
    }

    #[test]
    fn bit_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("BIT"));
            assert!(seen.insert(c.code.as_str().to_owned()));
            assert_ne!(c.summary, "");
            assert!(c.explanation.contains("Severity: "));
            let want = match c.code.severity() {
                Some(sc_api::diag::Severity::Error) => "Severity: error.",
                Some(sc_api::diag::Severity::Warning) => "Severity: warning.",
                Some(sc_api::diag::Severity::Note) => "Severity: note.",
                None => panic!("{} has no severity", c.code.as_str()),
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
