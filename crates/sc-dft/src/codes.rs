//! The diagnostic codes of this crate. Range `DFT00xx`: the chain record, the scan rule check
//! and the insertion of the chains.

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

/// The scan enable port did not exist and was created.
pub const SE_CREATED: Code = Code::note("DFT0024");
/// The test mode port did not exist and was created.
pub const TM_CREATED: Code = Code::note("DFT0025");
/// Scan in ports were created.
pub const IN_CREATED: Code = Code::note("DFT0026");
/// Scan out ports were created.
pub const OUT_CREATED: Code = Code::note("DFT0027");
/// A port with a default name existed as an unread input and is used.
pub const PORT_REUSED: Code = Code::note("DFT0028");
/// A default port name was taken, another name is used.
pub const PORT_RENAMED: Code = Code::note("DFT0029");
/// Mixed clocks are not offered.
pub const MIX_CLOCKS: Code = Code::error("DFT0030");
/// The design has a scan record already.
pub const ALREADY_SCANNED: Code = Code::error("DFT0031");
/// No flop can be scanned.
pub const NO_FLOPS: Code = Code::error("DFT0032");
/// The rule check found a violation that the insertion does not fix.
pub const BLOCKED: Code = Code::error("DFT0033");
/// A port named for the insertion cannot be used.
pub const BAD_PORT: Code = Code::error("DFT0034");
/// The number of named scan ports is not the number of chains.
pub const PORT_COUNT: Code = Code::error("DFT0035");
/// Dedicated and shared scan ports were both named for one end.
pub const PORTS_BOTH: Code = Code::error("DFT0036");
/// The libraries have no cell the insertion needs.
pub const NO_CELL: Code = Code::error("DFT0037");
/// An asynchronous control cannot be forced inactive.
pub const CANNOT_HOLD: Code = Code::error("DFT0038");
/// A port is needed at both values.
pub const HELD_CONFLICT: Code = Code::error("DFT0039");
/// The test enables of the clock gates, rewired or kept.
pub const GATES_DONE: Code = Code::note("DFT0040");
/// Asynchronous controls forced inactive in test mode.
pub const RESETS_FIXED: Code = Code::note("DFT0041");
/// Ports that hold asynchronous controls inactive in test.
pub const RESETS_HELD: Code = Code::note("DFT0042");
/// A scannable flop has neither a scan cell nor a multiplexer.
pub const NO_MUX: Code = Code::error("DFT0043");
/// The design is not as the insertion needs it.
pub const INTERNAL: Code = Code::error("DFT0044");
/// A flop without a scan cell has an output with no function and none that shows its state.
pub const NO_STATE_FUNCTION: Code = Code::error("DFT0045");
/// The scan data does not pass a link of a chain as recorded.
pub const SHIFT_LINK_REFUTED: Code = Code::error("DFT0046");
/// A chain cell does not take its scan in pin with the recorded inversion.
pub const SHIFT_CELL_REFUTED: Code = Code::error("DFT0047");
/// A link of a chain is not decided within the budget.
pub const SHIFT_UNDECIDED: Code = Code::warning("DFT0048");
/// The test period of the STIL protocol is the default, because the knob was not given.
pub const DEFAULT_TEST_PERIOD: Code = Code::note("DFT0049");
/// The design has no scan record, so there is no protocol to write.
pub const NO_RECORD: Code = Code::error("DFT0050");
/// A chain cell is not in the top module, so the design is not flat.
pub const NOT_FLAT: Code = Code::error("DFT0051");
/// A cell of a chain is not placed, so its scan pins have no position.
pub const CELL_UNPLACED: Code = Code::error("DFT0052");
/// `dft.reorder` is off: the chains stay as they are.
pub const REORDER_OFF: Code = Code::note("DFT0053");
/// Chains whose order was kept because no shorter order was found.
pub const CHAIN_KEPT: Code = Code::note("DFT0054");
/// Buffers that drove only the scan in pins of rewired links were removed.
pub const BUFFERS_REMOVED: Code = Code::note("DFT0055");
/// A scan port has no placed pin, so the links to it are left out of the scan wirelength.
pub const PORT_UNPLACED: Code = Code::note("DFT0056");
/// A library has no pin shapes, so the origin of the instance stands for its scan pins.
pub const PIN_NO_SHAPES: Code = Code::note("DFT0057");
/// The scan wirelength of `dft.report` is left out because chain cells are not flat or not placed.
pub const WL_LEFT_OUT: Code = Code::note("DFT0058");
/// The multiplexer in front of a chain cell does not drive the cell.
pub const MUX_NOT_LINKED: Code = Code::error("DFT0059");
/// A shared scan enable is named without a test mode port.
pub const SHARED_SE_NO_MODE: Code = Code::error("DFT0060");
/// The next state of a flop behind its multiplexer is neither its data pin nor the complement.
pub const DATA_POLARITY: Code = Code::error("DFT0061");
/// The scan out pin of a chain cell does not show the state of its library cell.
pub const SCAN_OUT_NOT_STATE: Code = Code::error("DFT0062");
/// The next state of a flop behind its multiplexer reads too many pins to check its polarity.
pub const POLARITY_TOO_WIDE: Code = Code::error("DFT0063");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: CHAIN_CELL_GONE,
        summary: "a scan chain cell was deleted",
        explanation: "The scan chain record names a cell at a position of a chain, and the design no longer has that instance: a step deleted it or a compaction dropped it. The chain is cut. The message names the chain, the position and the name the cell had. Run the stage `scan` again on the design, or restore the cell. Severity: error.",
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
        explanation: "A chain cell is one instance of a cell in one module, so the rule check needs each module that holds flops to be instantiated once. The message names the module and the number of its instances. Run the `uniquify` stage of `synthesize` first. The flops of the module are checked in the context of its first instance. Severity: error.",
    },
    CodeInfo {
        code: ASYNC_INTERNAL,
        summary: "an asynchronous control is driven from inside the design",
        explanation: "The asynchronous set or reset of a flop is driven by a flop or by logic, and it is not held inactive by the test constants, so shifting could reset the chain. The stage `scan` fixes it with `dft.reset_fix`; after the insertion none may be left. The message names the flop and the driver. Severity: error.",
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
        explanation: "The count of the clock gate cells of the design by what their enable does in shift: open (the enable or the test pin is 1), tied off (the test pin is tied to 0 and the stage `scan` wires it to the test signal), driven by logic, or without a test pin. The message gives each count. Severity: note.",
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
        explanation: "The port `scan_en` (scan enable) or `test_mode` does not exist in the top module and the design holds no scan record, so the rule check runs without a value for it. The stage `scan` creates the port. The message names the role and the port. Severity: note.",
    },
    CodeInfo {
        code: CHAIN_PIN_OPEN,
        summary: "a scan pin of a chain cell is not connected",
        explanation: "The scan in pin or the scan out pin that the record names for a chain cell is a live pin, but no net is connected to it: a step disconnected it, so the link is cut. The message names the chain and the positions (counted from 0). Severity: error.",
    },
    CodeInfo {
        code: INSERTED_GONE,
        summary: "a cell that the insertion added was deleted",
        explanation: "The record lists the cells that the stage `scan` added (multiplexers, reset fixes, the output multiplexer of a shared scan out, lockup latches) and one of them is not a live instance: a step deleted it. The message gives the number and the rows. Severity: error.",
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
    CodeInfo {
        code: SE_CREATED,
        summary: "the scan enable port was created",
        explanation: "No port of the top module has the name given for the scan enable (or the default `scan_en`), so the stage `scan` added an input port with that name. The message names the port. Severity: note.",
    },
    CodeInfo {
        code: TM_CREATED,
        summary: "the test mode port was created",
        explanation: "Something in the design reads the test mode (a reset fix, a clock gate test enable or the select of a shared scan out set to the test mode) and no port of the top module has the name given for it (or the default `test_mode`), so the stage `scan` added an input port with that name. The message names the port and what reads it. Severity: note.",
    },
    CodeInfo {
        code: IN_CREATED,
        summary: "scan in ports were created",
        explanation: "Each chain has a dedicated scan in port. The stage `scan` added the input ports listed in the message, with the names given in `scan_in` or the default `scan_in_<n>`. Severity: note.",
    },
    CodeInfo {
        code: OUT_CREATED,
        summary: "scan out ports were created",
        explanation: "Each chain has a dedicated scan out port. The stage `scan` added the output ports listed in the message, with the names given in `scan_out` or the default `scan_out_<n>`. Severity: note.",
    },
    CodeInfo {
        code: PORT_REUSED,
        summary: "an input port with a default name is used",
        explanation: "A port of the top module already has the default name of a test port and nothing reads it, so the stage `scan` uses it instead of adding one. Name the port in the parameter of the command to say that you mean it. The message names the port and its role. Severity: note.",
    },
    CodeInfo {
        code: PORT_RENAMED,
        summary: "a default port name is taken, another name is used",
        explanation: "A port, net or cell of the top module has the default name of a test port and it is not an unread input, so the stage `scan` adds the port under another name (the default with `_` and a number). The message names both. Name the port in the parameter of the command to choose it. Severity: note.",
    },
    CodeInfo {
        code: MIX_CLOCKS,
        summary: "mixed clocks are not offered",
        explanation: "`dft.mix` is `clocks`: chains that cross clock domains with lockup latches are not offered. Use `none` (one chain set per clock and edge) or `edges` (the falling-edge cells of one clock before its rising-edge cells). Severity: error.",
    },
    CodeInfo {
        code: ALREADY_SCANNED,
        summary: "the design has a scan record already",
        explanation: "The design holds a scan chain record, so the chains are inserted. The stage `scan` does not run twice on a design. Severity: error.",
    },
    CodeInfo {
        code: NO_FLOPS,
        summary: "no flop can be scanned",
        explanation: "The rule check found no scannable flop, so there is nothing to put in a chain. The classes of the flops that are not scanned are in the notes of `dft.check`. Severity: error.",
    },
    CodeInfo {
        code: BLOCKED,
        summary: "a rule violation that the insertion does not fix",
        explanation: "The rule check found a violation that the stage `scan` cannot fix (only an asynchronous control driven from inside the design is fixed). The message names the code of the first violation; run `dft.check` for all of them. Severity: error.",
    },
    CodeInfo {
        code: BAD_PORT,
        summary: "a named test port cannot be used",
        explanation: "A port named in a parameter of the stage `scan` is not a port of the top module (a scalar port, or a bit of a vector port written `name[bit]`) with the direction its role needs (an input for scan enable, test mode and a shared scan in; an output for a shared scan out), or a new port has the name of a net or cell. The message names the port and the role. Severity: error.",
    },
    CodeInfo {
        code: PORT_COUNT,
        summary: "the number of named scan ports is not the number of chains",
        explanation: "A list of scan in or scan out ports (dedicated or shared) names a port per chain, and its length is not the number of chains that `dft.chains` and `dft.max_length` give. The message gives both numbers. Severity: error.",
    },
    CodeInfo {
        code: PORTS_BOTH,
        summary: "dedicated and shared scan ports are both named",
        explanation: "The scan in (or the scan out) ports are named both as dedicated ports (`scan_in`, `scan_out`) and as shared functional ports (`shared_scan_in`, `shared_scan_out`). Name one of them. Severity: error.",
    },
    CodeInfo {
        code: NO_CELL,
        summary: "the libraries have no cell the insertion needs",
        explanation: "The stage `scan` needs a usable inverter, a 2-input AND cell, a 2-input OR cell or a 2-input multiplexer (or an AND-OR cell) from the libraries and there is none. The message names the cell and what needs it. Severity: error.",
    },
    CodeInfo {
        code: CANNOT_HOLD,
        summary: "an asynchronous control cannot be forced inactive",
        explanation: "No value of any pin of the asynchronous set or reset function of a flop makes it inactive, so `dft.reset_fix` cannot force it inactive in test mode. The message names the flop. Severity: error.",
    },
    CodeInfo {
        code: HELD_CONFLICT,
        summary: "a port is needed at both values",
        explanation: "Asynchronous controls of two flops hang on one top input and one needs it at 0 and the other at 1 to be inactive, so no test value holds both. The message names the port. Severity: error.",
    },
    CodeInfo {
        code: GATES_DONE,
        summary: "the test enables of the clock gates",
        explanation: "The count of the clock gates whose test enable the stage `scan` wired to the test signal (it was tied to 0) and of those it kept (the enable is open in shift, driven from a port, or the cell has no test pin). The message gives both counts and the test signal. Severity: note.",
    },
    CodeInfo {
        code: RESETS_FIXED,
        summary: "asynchronous controls forced inactive in test mode",
        explanation: "The asynchronous set or reset of the flops listed was driven from inside the design. The stage `scan` put a gate on the test mode in front of each so it is inactive in test. The message gives the number of controls and of gates. Severity: note.",
    },
    CodeInfo {
        code: RESETS_HELD,
        summary: "ports hold asynchronous controls inactive in test",
        explanation: "The asynchronous controls of some flops come from top inputs. The test protocol holds these ports at the value that makes the controls inactive; the record lists them. The message names the ports and the values. Severity: note.",
    },
    CodeInfo {
        code: NO_MUX,
        summary: "a flop has neither a scan cell nor a multiplexer",
        explanation: "A scannable flop has no scan cell and no multiplexer of the test-ready mapping in front of its data pin. Map the design with `scan` on before the insertion. The message names the flop. Severity: error.",
    },
    CodeInfo {
        code: INTERNAL,
        summary: "the design is not as the insertion needs it",
        explanation: "An instance, module or pin that the rule check reported is not where the insertion looks for it (a module the top does not reach, a port the plan named that has no net, a test pin that does not resolve). The message says which. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: NO_STATE_FUNCTION,
        summary: "a flop output has no function, so the state pin is not known",
        explanation: "A scannable flop has no scan cell, so its scan out is the output that shows the stored value. The library gives that output a function of the state for the cells it knows; this cell has an output with no function and no output with one, so the pin that shows the state is not guessed. The message names the flop and the output. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SHIFT_LINK_REFUTED,
        summary: "the scan data does not pass a link of a chain",
        explanation: "The shift proof, under the shift constants, found that the net at the scan in pin of a chain cell does not carry the value of the scan out pin of the previous cell (the first cell: of the scan in port; the end of the chain: the scan out port does not carry the scan out pin of the last cell). A swapped pin, a cut link, an inverter or logic in the link causes it. The message names the chain and the positions, counted from 0, and says whether the value arrives inverted. Severity: error.",
    },
    CodeInfo {
        code: SHIFT_CELL_REFUTED,
        summary: "a chain cell does not take its scan in pin as recorded",
        explanation: "The shift proof, under the shift constants, found that the scan out pin of a chain cell after a clock edge does not show the value at its scan in pin with the inversion the record names: the cell does not shift, or the record has the wrong inversion. The message names the chain and the positions, counted from 0. Severity: error.",
    },
    CodeInfo {
        code: SHIFT_UNDECIDED,
        summary: "a link of a chain is not decided",
        explanation: "The shift proof could not decide a link: the solver used its budget of `sat.inproc_conflicts` conflicts, the cone is larger than the limit, or the library gives the cell no function the proof can read. The link is neither proved nor refuted and is counted. The message names the chain and the positions, counted from 0. Severity: warning.",
    },
    CodeInfo {
        code: DEFAULT_TEST_PERIOD,
        summary: "the test period is the default",
        explanation: "`io.write_stil` writes the period of a test vector from the knob `dft.test_period_ns`. The knob was not given, so the protocol takes its default, 100 ns. The message gives the period. Give the knob to choose the test clock of the tester. Severity: note.",
    },
    CodeInfo {
        code: NO_RECORD,
        summary: "the design has no scan record",
        explanation: "`io.write_stil`, `dft.reorder` and `dft.report` read the scan record, which the stage `scan` makes. The design has none, so there are no chains. Run the stage `scan` first. Severity: error.",
    },
    CodeInfo {
        code: NOT_FLAT,
        summary: "a chain cell is not in the top module",
        explanation: "`dft.reorder` reconnects scan links with nets of one module, so every cell of every chain must be an instance of the top module, as after `design.flatten`. A cell is in a lower module. The message names the chain, the position and the cell. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: CELL_UNPLACED,
        summary: "a cell of a chain is not placed",
        explanation: "`dft.reorder` measures and orders the scan links by the positions of the scan pins, so every chain cell must be placed. The message names the number of cells with no position and the first names. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: REORDER_OFF,
        summary: "dft.reorder is off, the chains stay as they are",
        explanation: "The knob `dft.reorder` is off, so `dft.reorder` changes nothing. It still measures the scan wirelength of the chains and reports it, so a flow can compare the runs with and without the reorder. Severity: note.",
    },
    CodeInfo {
        code: CHAIN_KEPT,
        summary: "a chain keeps its order, no shorter order was found",
        explanation: "A chain keeps its order unless the new order is shorter. For these chains the search found no shorter order, so the chain is as before. The message gives the count and the first names. Severity: note.",
    },
    CodeInfo {
        code: BUFFERS_REMOVED,
        summary: "buffers on rewired scan links were removed",
        explanation: "A buffer whose output drove only the scan in pin of a link that `dft.reorder` rewired has no load left, and is removed with its net. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: PORT_UNPLACED,
        summary: "a scan port has no placed pin",
        explanation: "The scan in or scan out port of a chain has no placed I/O pin, so the link between it and its cell has no length: it is left out of the scan wirelength and the order of the chain is free at that end. The message names the ports. Severity: note.",
    },
    CodeInfo {
        code: PIN_NO_SHAPES,
        summary: "a library has no pin shapes, the instance origin stands for the scan pins",
        explanation: "The library cell of a chain cell has no pin shapes (a library made without LEF), so a scan pin has no position of its own and the origin of the instance stands for it. The distances of the links are then those between cell origins. The message gives the count of cells and the first names. Severity: note.",
    },
    CodeInfo {
        code: WL_LEFT_OUT,
        summary: "the scan wirelength is left out of the report",
        explanation: "`dft.report` reports the scan wirelength only when the design is flat and every chain cell is placed. When a cell is below the top module (`DFT0051`) or not placed (`DFT0052`) the wirelength fields are left out for all chains. The message gives the number of cells whose wirelength is left out and the cause (the message of `DFT0051` or `DFT0052`). Severity: note.",
    },
    CodeInfo {
        code: MUX_NOT_LINKED,
        summary: "the multiplexer in front of a chain cell does not drive it",
        explanation: "The scan in pin of a chain cell is on another instance, the multiplexer in front of a flop with no scan cell, and no output pin of that multiplexer shares a net with a pin of the flop, so the pair cannot be written as a DEF `ORDERED` list. The message names the chain and the position. Severity: error.",
    },
    CodeInfo {
        code: SHARED_SE_NO_MODE,
        summary: "a shared scan enable needs a test mode port",
        explanation: "`shared_scan_enable` names a functional input that carries the scan enable. The insertion gates it with the test mode (the scan enable inside the design is the test mode AND that input), so that the functional input cannot shift a chain in functional mode. Without a `test_mode` port there is nothing to gate with. Name an existing port or the port to create as `test_mode`. Severity: error.",
    },
    CodeInfo {
        code: DATA_POLARITY,
        summary: "the next state of a flop behind its multiplexer does not follow the data pin",
        explanation: "A scannable flop with no scan cell takes the scan data through the multiplexer in front of one of its input pins. The chain records whether the cell inverts the data, so the insertion reads the next state function of the library cell over every value of its other pins and of its state: it must be that pin (a flop such as `next_state : \"D\"`) or its complement (`next_state : \"!D\"`) wherever it depends on the pin. This cell's next state depends on the pin in both senses, or not at all, or the library gives it none, so the inversion is not known and none is guessed. The message names the flop and the pin. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SCAN_OUT_NOT_STATE,
        summary: "the scan out pin of a chain cell does not show the state of its cell",
        explanation: "The STIL protocol marks where the scan data is inverted between the states of the cells of a chain. The record holds the inversion from the scan in to the scan out of each cell, and the function of the scan out pin in the library says how much of it is behind the state: the pin shows the state or its complement. This cell is no library cell, its library cell has no such pin, or the function of the pin is missing or is not the state or its complement, so the place of the inversion is not known and none is guessed. The message names the chain, the position, the cell and the pin. No protocol is written. Severity: error.",
    },
    CodeInfo {
        code: POLARITY_TOO_WIDE,
        summary: "the next state of a flop behind its multiplexer reads too many pins to check",
        explanation: "To record whether a flop behind its scan multiplexer inverts the data, the insertion tries every value of the other pins and of the state in the next state function of the library cell. It tries at most 10 other pins; this cell's next state reads more, so the polarity is not checked and none is guessed. The message names the flop, the pin and the number of other pins. The design is unchanged. Severity: error.",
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
