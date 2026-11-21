//! The diagnostic codes of this crate. Range `DFT00xx`: the chain record and the scan rule
//! check.

use std::fmt::Write as _;

use sc_api::diag::{Code, CodeInfo};

/// A cell of a chain was deleted.
pub const CHAIN_CELL_GONE: Code = Code::error("DFT0001");
/// A scan pin of a chain cell is not a live pin of its cell.
pub const CHAIN_PIN_GONE: Code = Code::error("DFT0002");
/// A port of the record was deleted.
pub const PORT_GONE: Code = Code::error("DFT0003");
/// The clock of a chain cell does not reach the domain port of its chain.
pub const CHAIN_CLOCK: Code = Code::error("DFT0004");
/// A module is instantiated more than once.
pub const SHARED_MODULE: Code = Code::error("DFT0005");
/// An asynchronous control is driven from inside the design and not held.
pub const ASYNC_INTERNAL: Code = Code::error("DFT0006");
/// An asynchronous control is active under the test constants.
pub const ASYNC_ACTIVE: Code = Code::error("DFT0007");
/// A combinational loop.
pub const COMB_LOOP: Code = Code::error("DFT0008");
/// A clock gate is not open in shift.
pub const GATE_CLOSED: Code = Code::error("DFT0009");
/// A query of the rule check was not decided within its budget.
pub const UNDECIDED: Code = Code::warning("DFT0010");
/// Flops left out of the chains by the user.
pub const CLASS_USER: Code = Code::note("DFT0011");
/// Flops whose clock does not reach a top clock port in test mode.
pub const CLASS_CLOCK: Code = Code::warning("DFT0012");
/// Flops with no scan cell, left out by `dft.no_scan_twin`.
pub const CLASS_NO_TWIN: Code = Code::note("DFT0013");
/// Macros, whose state is not scanned.
pub const CLASS_MACRO: Code = Code::note("DFT0014");
/// Latches, which are not in a chain.
pub const CLASS_LATCH: Code = Code::note("DFT0015");
/// The clock gates of the design and their test enables.
pub const GATE_TALLY: Code = Code::note("DFT0016");
/// The design has no top module.
pub const NO_TOP: Code = Code::error("DFT0017");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("DFT0018");
/// A planned test port is not a port of the top module.
pub const NO_TEST_PORT: Code = Code::note("DFT0019");

/// A scan pin of a chain cell is not connected.
pub const CHAIN_PIN_OPEN: Code = Code::error("DFT0020");
/// A cell that the insertion added was deleted.
pub const INSERTED_GONE: Code = Code::error("DFT0021");
/// A scannable flop is in no chain.
pub const NOT_IN_CHAIN: Code = Code::error("DFT0022");
/// A cell is in the chains more than once.
pub const CELL_TWICE: Code = Code::error("DFT0023");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: CHAIN_CELL_GONE,
        summary: "a scan chain cell was deleted",
        explanation: "The scan chain record names a cell at a position of a chain, and the design no longer has that instance: a step deleted it or a compaction dropped it. The chain is cut. The message names the chain, the position and the name the cell had. Run `dft.insert` again on the design, or restore the cell. Severity: error.",
    },
    CodeInfo {
        code: CHAIN_PIN_GONE,
        summary: "a scan pin of a chain cell is gone",
        explanation: "The scan chain record names the scan in pin and the scan out pin of each cell, and one of them is not a live pin of the cell now: a step disconnected or deleted it. The chain is cut. The message names the chain, the position, the cell and the pin role. Severity: error.",
    },
    CodeInfo {
        code: PORT_GONE,
        summary: "a port of the scan record was deleted",
        explanation: "A test port (scan enable, test mode, a held port) or the scan in or scan out port of a chain is not a live port of the design. The message names the chain or the role and the port row. Severity: error.",
    },
    CodeInfo {
        code: CHAIN_CLOCK,
        summary: "the clock of a chain cell does not reach the domain port of its chain",
        explanation: "A cell of a chain is a flop whose clock, traced through buffers, inverters and clock gates that are open in shift, does not reach the clock port and edge that the chain records as its domain: it reaches another port, or no top port at all. The chain cannot shift as recorded. The message names the chain, the position and the cell. Severity: error.",
    },
    CodeInfo {
        code: SHARED_MODULE,
        summary: "a module is instantiated more than once",
        explanation: "A chain cell is one instance of a cell in one module, so the rule check needs each module that holds flops to be instantiated once. The message names the module and the number of its instances. Run `synth.uniquify` first. The flops of the module are checked in the context of its first instance. Severity: error.",
    },
    CodeInfo {
        code: ASYNC_INTERNAL,
        summary: "an asynchronous control is driven from inside the design",
        explanation: "The asynchronous set or reset of a flop is driven by a flop or by logic, and it is not held inactive by the test constants, so shifting could reset the chain. `dft.insert` fixes it with `dft.reset_fix`; after the insertion none may be left. The message names the flop and the driver. Severity: error.",
    },
    CodeInfo {
        code: ASYNC_ACTIVE,
        summary: "an asynchronous control is active under the test constants",
        explanation: "With the scan enable and the test mode port at their test values, the asynchronous set or reset of a flop is at its active level, so the flop does not shift. The message names the flop, the mode (shift or capture) and the control. Severity: error.",
    },
    CodeInfo {
        code: COMB_LOOP,
        summary: "a combinational loop",
        explanation: "The cells of a module include a loop through combinational cells, so the test values cannot be propagated through it. The message names the module, the number of cells that stay unevaluated and the first of them. Severity: error.",
    },
    CodeInfo {
        code: GATE_CLOSED,
        summary: "a clock gate is not open in shift",
        explanation: "After the chains are inserted, a clock gate of the design must be open in shift: its enable, or its test pin, is 1 under the shift constants. The message names the gate and why it is not (its test pin is tied off, is driven by logic, or the cell has none). Severity: error.",
    },
    CodeInfo {
        code: UNDECIDED,
        summary: "a query of the rule check was not decided",
        explanation: "The three-valued propagation left a net on a clock or control path unknown, and the solver did not decide within `sat.inproc_conflicts` conflicts whether the net is constant under the test constants. The net is read as unknown, so the rule that needed it counts it as not held. The message gives the number of such queries and the first nets. Severity: warning.",
    },
    CodeInfo {
        code: CLASS_USER,
        summary: "flops left out of the chains by the user",
        explanation: "The flops here match a pattern of `dft.exclude`, so they are not scanned. The message gives their number and the first names. Severity: note.",
    },
    CodeInfo {
        code: CLASS_CLOCK,
        summary: "flops with an uncontrollable clock",
        explanation: "The clock pin of each flop here does not trace to a top input through buffers, inverters and clock gates that are open in shift: it comes from a flop or from logic, is constant under the test constants, or passes a gate that is not open. A tester cannot drive such a flop, so it is not scanned. The message gives their number, the first names and the first reason. Severity: warning.",
    },
    CodeInfo {
        code: CLASS_NO_TWIN,
        summary: "flops with no scan cell, left out",
        explanation: "No scan cell of the libraries has the function of the flops here and `dft.no_scan_twin` is `exclude`, so they stay plain flops and are not scanned. The message gives their number and the first names. Severity: note.",
    },
    CodeInfo {
        code: CLASS_MACRO,
        summary: "macros are not scanned",
        explanation: "The instances here are macros (block cells) that hold state. Their state is not in a chain. The message gives their number and the first names. Severity: note.",
    },
    CodeInfo {
        code: CLASS_LATCH,
        summary: "latches are not in a chain",
        explanation: "The cells here are latches. A latch is not a scan cell and is not put in a chain. The message gives their number and the first names. Severity: note.",
    },
    CodeInfo {
        code: GATE_TALLY,
        summary: "the clock gates and their test enables",
        explanation: "The count of the clock gate cells of the design by what their enable does in shift: open (the enable or the test pin is 1), tied off (the test pin is tied to 0 and `dft.insert` wires it to the test signal), driven by logic, or without a test pin. The message gives each count. Severity: note.",
    },
    CodeInfo {
        code: NO_TOP,
        summary: "the design has no top module",
        explanation: "The scan rule check starts at the top module and the design has none. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "the design has no library set",
        explanation: "The scan rule check reads the function and the sequential data of each cell from the libraries and the design holds no library set. Run `lib.load` first. Severity: error.",
    },
    CodeInfo {
        code: NO_TEST_PORT,
        summary: "a planned test port is not a port of the top module",
        explanation: "The port `scan_en` (scan enable) or `test_mode` does not exist in the top module and the design holds no scan record, so the rule check runs without a value for it. `dft.insert` creates the port. The message names the role and the port. Severity: note.",
    },
    CodeInfo {
        code: CHAIN_PIN_OPEN,
        summary: "a scan pin of a chain cell is not connected",
        explanation: "The scan in pin or the scan out pin that the record names for a chain cell is a live pin, but no net is connected to it: a step disconnected it, so the link is cut. The message names the chain and the positions (counted from 0). Severity: error.",
    },
    CodeInfo {
        code: INSERTED_GONE,
        summary: "a cell that the insertion added was deleted",
        explanation: "The record lists the cells that `dft.insert` added (multiplexers, reset fixes, the output multiplexer of a shared scan out, lockup latches) and one of them is not a live instance: a step deleted it. The message gives the number and the rows. Severity: error.",
    },
    CodeInfo {
        code: NOT_IN_CHAIN,
        summary: "a scannable flop is in no chain",
        explanation: "With a scan record in the design, every flop that the rule check finds scannable must be a cell of a chain, and this one is not: it was added after the insertion, or a step took it out. The message gives the number and the first names. Severity: error.",
    },
    CodeInfo {
        code: CELL_TWICE,
        summary: "a cell is in the chains more than once",
        explanation: "An instance is named at two places of the chains of the record, in one chain or in two. The message gives the number and the first names. Severity: error.",
    },
];

/// The first `n` names as text, with a count of the rest.
#[must_use]
pub fn first_names(names: &[String], n: usize) -> String {
    let mut out = names
        .iter()
        .take(n)
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > n {
        let _ = write!(out, " and {} more", names.len() - n);
    }
    out
}
