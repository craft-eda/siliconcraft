//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// A self-check found an output that differs.
pub const CHK0001: Code = Code::error("CHK0001");
/// A self-check is too complex to decide.
pub const CHK0002: Code = Code::warning("CHK0002");
/// The counterexample of a difference does not replay.
pub const CHK0003: Code = Code::error("CHK0003");
/// A cut point has no partner.
pub const CHK0101: Code = Code::error("CHK0101");
/// A module has a combinational loop.
pub const CHK0102: Code = Code::error("CHK0102");
/// A cut does not match its module or its patterns.
pub const CHK0103: Code = Code::error("CHK0103");
/// Two cut points of one circuit have the same key.
pub const CHK0104: Code = Code::error("CHK0104");
/// A cut literal or a fanin uses a deleted node.
pub const CHK0105: Code = Code::error("CHK0105");
/// A gate reads a node of another module.
pub const CHK0106: Code = Code::error("CHK0106");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: CHK0001,
        summary: "self-check failed",
        explanation: "Simulation or SAT showed that an output of the checked circuit differs from \
                      the same output of the reference circuit. The message names the output and \
                      lists an input assignment (a counterexample) on which they differ. The pass \
                      that made the circuit is a bug. This is a check of our own work; sign-off is \
                      the external checker. Severity: error.",
    },
    CodeInfo {
        code: CHK0002,
        summary: "self-check too complex",
        explanation: "The SAT solver used all the conflicts its budget allows on an output and \
                      found no answer, so the output is undecided: it is neither shown equal nor \
                      shown different. Budgets count conflicts, not time. The message names the \
                      output. The caller says what an undecided output costs: a warning and a \
                      count in the stage `map` and `synth.check`. Severity: warning.",
    },
    CodeInfo {
        code: CHK0003,
        summary: "self-check counterexample does not replay",
        explanation: "Before a self-check reports an output as different (`CHK0001`), it \
                      simulates both circuits on the counterexample. Here the simulation did not \
                      show the difference, so the check itself is wrong (its encoding or its \
                      solver), not the circuit, and the check gives no verdict. The message names \
                      the output. Severity: error.",
    },
    CodeInfo {
        code: CHK0101,
        summary: "cut point without a partner",
        explanation: "Two circuits are compared at their cut points, which are paired by key. A \
                      point of one circuit has no key, or no point with the same key in the other \
                      circuit, so the two circuits cannot be compared. The message names the \
                      point. A pass that adds or removes a register, a cell or an instance needs \
                      a pairing key for it. Severity: error.",
    },
    CodeInfo {
        code: CHK0102,
        summary: "combinational loop",
        explanation: "Simulation orders the nodes of a module by their fanins, and the fanins of \
                      a node reach the node again without passing a sequential element, a cell \
                      or an instance. Such a module cannot be simulated or encoded. The message \
                      names a node on the loop. Severity: error.",
    },
    CodeInfo {
        code: CHK0103,
        summary: "cut does not match the module",
        explanation: "A cut or a pattern set given to a check does not describe the module: a \
                      node that is a source of the logic (an input, a register output, a cell or \
                      instance output) is missing from the cut inputs or listed twice, a cut \
                      literal is outside the circuit or in another module, or the patterns have \
                      a different number of rows than the cut has inputs. The message names the node or the \
                      counts. Severity: error.",
    },
    CodeInfo {
        code: CHK0104,
        summary: "two cut points with the same key",
        explanation: "Cut points are paired by key, and two points of one circuit have the same \
                      key, so the pairing is ambiguous. The message names the key. Check that \
                      the names of registers, cells and instances are unique in their module. \
                      Severity: error.",
    },
    CodeInfo {
        code: CHK0105,
        summary: "use of a deleted node",
        explanation: "A cut input or output, or the fanin of a live gate, is a node that has been \
                      deleted, so its value is not defined. The message names the node. The \
                      pass that left the reference is a bug. Severity: error.",
    },
    CodeInfo {
        code: CHK0106,
        summary: "fanin in another module",
        explanation: "A live gate of the checked module reads a node of another module. A \
                      check works on one module at a time, so that node has no value in it. The \
                      Bit IR keeps every use inside its module, so the pass that made the gate is \
                      a bug. The message names the gate and the node. Severity: error.",
    },
];
