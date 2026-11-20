//! The diagnostic codes of the replay (`RPL`).

use sc_api::diag::{Code, CodeInfo};

/// Flops paired by the packed-array layout.
pub const RPL0001: Code = Code::note("RPL0001");
/// Design cannot be replayed.
pub const RPL0002: Code = Code::error("RPL0002");
/// Activity of the trace has no entry for a bit.
pub const RPL0003: Code = Code::error("RPL0003");
/// Hierarchical netlist.
pub const RPL0004: Code = Code::error("RPL0004");
/// Graph refused.
pub const RPL0005: Code = Code::error("RPL0005");
/// Clock not in the trace.
pub const RPL0006: Code = Code::error("RPL0006");
/// No cycle in the window.
pub const RPL0007: Code = Code::error("RPL0007");
/// Trace without a usable time scale.
pub const RPL0008: Code = Code::error("RPL0008");
/// Values do not fit in memory.
pub const RPL0009: Code = Code::error("RPL0009");
/// Samples with X, Z or no value.
pub const RPL0010: Code = Code::warning("RPL0010");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: RPL0001,
        summary: "flops paired by the packed-array layout",
        explanation: "Flops of an array register (two indices, `rdata_q_reg[e][b]`) are paired with the one vector the trace holds for the register, by the layout of a packed array of IEEE 1800: element `e`, bit `b` of elements of `W` bits is bit `e * W + b`. The rule assumes that the outer range of the RTL array descends (`[E-1:0]`). The netlist does not keep the range and the replay holds no elaborated RTL, so the assumption is not checked; a wrong one pairs flops with the wrong bits. The message gives the number of flops paired by the rule and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0002,
        summary: "design cannot be replayed",
        explanation: "The design has no top module or no library set. The replay evaluates the cell functions of the library on the nets of the top module. Load the libraries and the netlist first. Severity: error.",
    },
    CodeInfo {
        code: RPL0003,
        summary: "activity of the trace has no entry for a bit",
        explanation: "The pass over the trace that counts the toggles of every bit returned no result for a bit of a variable under the scope. This is a fault of the program, not of the file. The message names the bit. Severity: error.",
    },
    CodeInfo {
        code: RPL0004,
        summary: "netlist is hierarchical",
        explanation: "The top module instantiates modules. The replay reads a flat netlist of library cells; the pairing of registers and nets by name has no meaning across module boundaries it does not follow. Flatten the design first. The message gives the number of module instances and the first. Severity: error.",
    },
    CodeInfo {
        code: RPL0005,
        summary: "graph of the replay refused",
        explanation: "The simulation kernel refused a node of the graph, or a function of the library is not well formed (an AIG whose and-node reads a node that does not exist yet, or whose output names no node). The message says which. Severity: error.",
    },
    CodeInfo {
        code: RPL0006,
        summary: "clock not in the trace",
        explanation: "The trace has no one-bit signal with the name given as the clock directly in the scope. The clock is a signal of the scope, named as the clock port of the top module. The message gives the name looked for. Severity: error.",
    },
    CodeInfo {
        code: RPL0007,
        summary: "no cycle in the window",
        explanation: "The window of the trace has no rising edge of the clock, so there is no cycle to replay. Widen the window, or check the clock. Severity: error.",
    },
    CodeInfo {
        code: RPL0008,
        summary: "trace without a usable time scale",
        explanation: "The trace has no time scale, or one that is no whole number of femtoseconds per tick. The duration of the cycles, and so the toggle densities, need it. Write the file with a time scale. Severity: error.",
    },
    CodeInfo {
        code: RPL0009,
        summary: "values do not fit in memory",
        explanation: "The values of one block (`nodes x W x 8` bytes) cannot be allocated, even for `W` of 1 words. The message gives the nodes and the words. Severity: error.",
    },
    CodeInfo {
        code: RPL0010,
        summary: "samples with X, Z or no value",
        explanation: "Sampled bits of the ports and registers were X, Z or had no value in some cycles. The replay takes them as 0. The message gives the count of sampled bits and cycles. Severity: warning.",
    },
];
