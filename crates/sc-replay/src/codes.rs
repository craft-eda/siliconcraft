//! The diagnostic codes of the replay (`RPL`).
//!
//! One meaning per code: the first block are the faults and limits of a run, the second the
//! classes of the pairing and of the nets, one code each, raised with the count and the first
//! names of the class.

use craft_api::diag::{Code, CodeInfo};

/// Flops paired by the packed-array layout.
pub const RPL0001: Code = Code::note("RPL0001");
/// Design cannot be replayed.
pub const RPL0002: Code = Code::error("RPL0002");
/// Activity of the trace has no entry for a bit.
pub const RPL0003: Code = Code::error("RPL0003");
/// Netlist is hierarchical.
pub const RPL0004: Code = Code::error("RPL0004");
/// Graph of the replay refused by the kernel.
pub const RPL0005: Code = Code::error("RPL0005");
/// Clock not in the trace.
pub const RPL0006: Code = Code::error("RPL0006");
/// No cycle in the window.
pub const RPL0007: Code = Code::error("RPL0007");
/// Trace without a usable time scale.
pub const RPL0008: Code = Code::error("RPL0008");
/// Values do not fit the memory limit.
pub const RPL0009: Code = Code::error("RPL0009");
/// Samples with X, Z or no value.
pub const RPL0010: Code = Code::warning("RPL0010");
/// Function of the library is not well formed.
pub const RPL0011: Code = Code::error("RPL0011");
/// Fault of the replay.
pub const RPL0012: Code = Code::error("RPL0012");
/// Memory cannot be allocated.
pub const RPL0013: Code = Code::error("RPL0013");
/// Clock is no input port of the top module.
pub const RPL0014: Code = Code::error("RPL0014");
/// Nets of another clock.
pub const RPL0015: Code = Code::warning("RPL0015");
/// Matched flops not clocked by the sampling clock.
pub const RPL0016: Code = Code::warning("RPL0016");
/// No input of the netlist matched the trace.
pub const RPL0017: Code = Code::error("RPL0017");
/// Fewer than two cycles in the window.
pub const RPL0018: Code = Code::error("RPL0018");
/// Simulated share below the minimum.
pub const RPL0019: Code = Code::error("RPL0019");
/// Low simulated share.
pub const RPL0020: Code = Code::warning("RPL0020");
/// `min_simulated_share` out of range.
pub const RPL0021: Code = Code::error("RPL0021");
/// Trace bits without the scope in their name.
pub const RPL0022: Code = Code::warning("RPL0022");
/// Array elements named by their scope.
pub const RPL0023: Code = Code::note("RPL0023");
/// Pins of the design not in the library cell.
pub const RPL0024: Code = Code::warning("RPL0024");
/// Flops that share a register bit.
pub const RPL0025: Code = Code::note("RPL0025");
/// Flops with an ambiguous register name.
pub const RPL0026: Code = Code::warning("RPL0026");
/// Flops whose register is in the trace but not this bit.
pub const RPL0027: Code = Code::note("RPL0027");
/// Array register that does not fit the layout.
pub const RPL0028: Code = Code::warning("RPL0028");
/// Flops whose register is not in the trace.
pub const RPL0029: Code = Code::note("RPL0029");
/// Flops with no register name.
pub const RPL0030: Code = Code::warning("RPL0030");
/// Sequential cells that are no flop.
pub const RPL0031: Code = Code::note("RPL0031");
/// Trace bits with an ambiguous name.
pub const RPL0032: Code = Code::note("RPL0032");
/// Bits of a register with flops, no flop, constant.
pub const RPL0033: Code = Code::note("RPL0033");
/// Bits of a register with flops, no flop, toggling.
pub const RPL0034: Code = Code::note("RPL0034");
/// Bits named like a register with no flop.
pub const RPL0035: Code = Code::note("RPL0035");
/// Trace bits that are no register.
pub const RPL0036: Code = Code::note("RPL0036");
/// Port bits with no bit in the trace.
pub const RPL0037: Code = Code::warning("RPL0037");
/// Port bits with an ambiguous name.
pub const RPL0038: Code = Code::warning("RPL0038");
/// Nets of the sampling clock.
pub const RPL0039: Code = Code::note("RPL0039");
/// Input ports with no bit in the trace.
pub const RPL0040: Code = Code::warning("RPL0040");
/// Outputs of flops with no register in the trace.
pub const RPL0041: Code = Code::note("RPL0041");
/// Outputs of other sequential cells.
pub const RPL0042: Code = Code::note("RPL0042");
/// Outputs of cells with an open input.
pub const RPL0043: Code = Code::warning("RPL0043");
/// Nets that read a net that is not simulated.
pub const RPL0044: Code = Code::note("RPL0044");
/// Nets in or after a loop of combinational cells.
pub const RPL0045: Code = Code::warning("RPL0045");
/// Outputs of cells with no usable function.
pub const RPL0046: Code = Code::warning("RPL0046");
/// Outputs of three-state pins.
pub const RPL0047: Code = Code::note("RPL0047");
/// Nets with no driver.
pub const RPL0048: Code = Code::warning("RPL0048");
/// Nets with more than one driver.
pub const RPL0049: Code = Code::warning("RPL0049");
/// Counts of cells that read the state of a flop with no register.
pub const RPL0050: Code = Code::note("RPL0050");
/// Counts of cells that read a pin that is not simulated.
pub const RPL0051: Code = Code::note("RPL0051");
/// Counts of cells that read a clock pin whose net carries no pulse.
pub const RPL0052: Code = Code::note("RPL0052");
/// Counts of cells larger than the counts read.
pub const RPL0053: Code = Code::note("RPL0053");
/// Counts of cells on an inout pin.
pub const RPL0054: Code = Code::note("RPL0054");
/// Output changes with more than one decisive pin.
pub const RPL0055: Code = Code::note("RPL0055");
/// Output changes no group applies to.
pub const RPL0056: Code = Code::warning("RPL0056");
/// Counts of cells that read the state of a latch or of a clock gate that is not followed.
pub const RPL0057: Code = Code::note("RPL0057");
/// Counts of cells that read a clock pin that is on no net.
pub const RPL0058: Code = Code::note("RPL0058");
/// Output changes of sequential cells with an asynchronous clear or preset holding.
pub const RPL0059: Code = Code::note("RPL0059");
/// Counts of the cells too many for 32 bit offsets.
pub const RPL0060: Code = Code::error("RPL0060");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: RPL0001,
        summary: "flops paired by the packed-array layout",
        explanation: "Flops of an array register (two indices, `rdata_q_reg[e][b]`) are paired with the one vector the trace holds for the register, by the layout of a packed array of IEEE 1800: element `e`, bit `b` of elements of `B` bits is bit `e * B + b`. The rule assumes that the outer range of the RTL array descends (`[E-1:0]`). The netlist does not keep the range and the replay holds no elaborated RTL, so the assumption is not checked; a wrong one pairs flops with the wrong bits. The message gives the number of flops paired by the rule and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0002,
        summary: "design cannot be replayed",
        explanation: "The design has no top module or no library set. The replay evaluates the cell functions of the library on the nets of the top module. Load the libraries and the netlist first. Severity: error.",
    },
    CodeInfo {
        code: RPL0003,
        summary: "activity of the trace has no entry for a bit",
        explanation: "The pass over the trace that counts the toggles of the unpaired bits of a register returned no result for a bit. This is a fault of the program, not of the file. The message names the bit. Severity: error.",
    },
    CodeInfo {
        code: RPL0004,
        summary: "netlist is hierarchical",
        explanation: "The top module instantiates modules. The replay reads a flat netlist of library cells; the pairing of registers and nets by name has no meaning across module boundaries it does not follow. Flatten the design first. The message gives the number of module instances and the first. Severity: error.",
    },
    CodeInfo {
        code: RPL0005,
        summary: "graph of the replay refused by the kernel",
        explanation: "The simulation kernel refused a node of the graph (too many nodes, or a table of more inputs than it takes). The message says which. Severity: error.",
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
        summary: "values do not fit the memory limit",
        explanation: "The memory of the replay (the tables of the nets, the graph, the counts, the names of the trace bits and the values of one block of `W` words per node) is above the limit of `memory_mb` even for `W` of 1 word and the smallest budget of the sampler's groups. The message gives the nets, the nodes, the bytes needed, that budget and the limit. Raise the limit, or replay a smaller design. Severity: error.",
    },
    CodeInfo {
        code: RPL0010,
        summary: "samples with X, Z or no value",
        explanation: "Sampled bits of the ports and registers were X, Z or had no value in some cycles. Each such sample takes the value of the cycle before, as the sample of a signal that did not change; a sample in the first cycle has no cycle before and is 0. The message gives the number of bits and of samples, the number in the first cycle, and the first bits. Severity: warning.",
    },
    CodeInfo {
        code: RPL0011,
        summary: "function of the library is not well formed",
        explanation: "A function of the library cell is an and-inverter graph whose and-node reads a node that does not exist yet, or whose output names no node. The message names the cell. Rebuild the library. Severity: error.",
    },
    CodeInfo {
        code: RPL0012,
        summary: "fault of the replay",
        explanation: "An internal rule of the replay did not hold (an input of a ready cell has no node). This is a fault of the program, not of the design or the file. The message says which rule. Severity: error.",
    },
    CodeInfo {
        code: RPL0013,
        summary: "memory cannot be allocated",
        explanation: "The allocator refused the values or the counts of the replay, though the size is within the limit of `memory_mb`. The message gives the bytes. Lower `words`, or free memory. Severity: error.",
    },
    CodeInfo {
        code: RPL0014,
        summary: "clock is no input port of the top module",
        explanation: "The name given as the clock is no input port of the top module, so no net of the design is the clock network and the sampling clock would be taken for data. The message gives the name. The clock is the name of the clock port of the top module and of a one-bit signal of the trace scope. Severity: error.",
    },
    CodeInfo {
        code: RPL0015,
        summary: "nets of another clock",
        explanation: "Nets that reach the clock pin of a flop, a latch or a clock gate (through combinational cells and clock gates) and are not driven from the sampling clock: the tree of another clock, or a signal that gates a clock in logic. They are not simulated, since a sample per cycle says nothing about them, and they take the clock constraints or propagation. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0016,
        summary: "matched flops not clocked by the sampling clock",
        explanation: "Flops paired with a register of the trace whose clock pin the sampling clock does not reach. The replay takes their value per cycle of the sampling clock; it is the register's value only if both clocks are the same. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0017,
        summary: "no input of the netlist matched the trace",
        explanation: "No port and no flop of the netlist is paired with a bit of the trace, so nothing is replayed. Check the scope and the names. The message gives the number of trace bits and of ports. Severity: error.",
    },
    CodeInfo {
        code: RPL0018,
        summary: "fewer than two cycles in the window",
        explanation: "The window has one rising edge, so the period of the clock, and with it the duration and the densities, is unknown. Widen the window. Severity: error.",
    },
    CodeInfo {
        code: RPL0019,
        summary: "simulated share below the minimum",
        explanation: "The share of nets that the replay simulates is below `min_simulated_share`. Nothing is stored. The message gives the share and the minimum, and the nets by class. Severity: error.",
    },
    CodeInfo {
        code: RPL0020,
        summary: "low simulated share",
        explanation: "The share of nets that the replay simulates is below 50 percent and no `min_simulated_share` was given. The other nets take propagation. The message gives the share and the nets by class. Severity: warning.",
    },
    CodeInfo {
        code: RPL0021,
        summary: "min_simulated_share out of range",
        explanation: "`min_simulated_share` is no number from 0 to 1. The message gives the value. Severity: error.",
    },
    CodeInfo {
        code: RPL0022,
        summary: "trace bits without the scope in their name",
        explanation: "Bits of variables under the scope whose name does not start with the scope (an escaped scope name). They are left out of the pairing. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0023,
        summary: "array elements named by their scope",
        explanation: "The trace names the elements of an unpacked array as a scope and one variable per element (`reg.reg[0]`). The replay reads such a name as `reg[0]`, with the bit index of the element appended, as the netlist names the flops. The message gives the number of bits renamed and the first. Severity: note.",
    },
    CodeInfo {
        code: RPL0024,
        summary: "pins of the design not in the library cell",
        explanation: "Pins of instances of the top module whose name is no pin of the library cell the instance is of (a netlist read against a library of another version). The net of such a pin is not read. The message gives the number and the first as `instance/pin`. Severity: warning.",
    },
    CodeInfo {
        code: RPL0025,
        summary: "flops that share a register bit",
        explanation: "More than one flop is paired with one bit of the trace (a register that synthesis duplicated). Each takes the value of the register. The message gives the number of flops and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0026,
        summary: "flops with an ambiguous register name",
        explanation: "Flops whose register name the trace holds more than once (more than one trace bit of that name). They get no pair and take propagation. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0027,
        summary: "flops whose register is in the trace but not this bit",
        explanation: "Flops whose register stem is in the trace with other bits but not this one. They get no pair and take propagation. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0028,
        summary: "array register that does not fit the layout",
        explanation: "Flops of an array register whose stem is in the trace as one vector, but the vector does not fit the packed-array layout: `E * B` differs from its width, or its range is not `[width-1:0]`. They get no pair. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0029,
        summary: "flops whose register is not in the trace",
        explanation: "Flops whose register stem is not in the trace at all. They get no pair and take propagation. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0030,
        summary: "flops with no register name",
        explanation: "Flops whose instance name is no `<register>_reg` with integer indices. They get no pair. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0031,
        summary: "sequential cells that are no flop",
        explanation: "Latches, clock gates and cells with a clock and no next-state function. They are never paired and the nets they drive are not simulated. The message gives the number by kind and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0032,
        summary: "trace bits with an ambiguous name",
        explanation: "Bits of the trace whose name more than one trace bit holds, or that more than one flop claims by name. They are paired with no flop. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0033,
        summary: "bits of a register with flops, no flop, constant",
        explanation: "Bits of the trace in a register of which other bits have a flop, but this bit has none (synthesis removed it), and that do not change in the window. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0034,
        summary: "bits of a register with flops, no flop, toggling",
        explanation: "The same as `RPL0033`, but the bit changes in the window: the netlist has no flop for a bit that moves. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0035,
        summary: "bits named like a register with no flop",
        explanation: "Bits whose name ends in `_q` and whose register has no flop in the netlist. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0036,
        summary: "trace bits that are no register",
        explanation: "Bits of the trace that are no register: wires, ports and signals of generate scopes. Ports are paired by name (`RPL0037`). The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0037,
        summary: "port bits with no bit in the trace",
        explanation: "Port bits of the top module with no bit of the same name directly in the scope of the trace. An input port among them takes propagation. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0038,
        summary: "port bits with an ambiguous name",
        explanation: "Port bits whose name more than one bit of the trace holds directly in the scope. They are paired with none. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0039,
        summary: "nets of the sampling clock",
        explanation: "Nets that the clock port reaches through combinational cells and clock gates (a flop, a latch or a macro ends the tree). They are not simulated: the replay samples once per cycle. They take the clock constraints. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0040,
        summary: "input ports with no bit in the trace",
        explanation: "Nets of input ports for which the trace has no bit of that name. They are not simulated, and what they reach takes propagation. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0041,
        summary: "outputs of flops with no register in the trace",
        explanation: "Nets driven by a flop that no register of the trace is paired with. They are not simulated and what they reach takes propagation. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0042,
        summary: "outputs of other sequential cells",
        explanation: "Nets driven by a latch, a clock gate or a clock cell that is not on the clock network. They are not simulated. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0043,
        summary: "outputs of cells with an open input",
        explanation: "Nets driven by a combinational cell with an input pin on no net. They are not simulated. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0044,
        summary: "nets that read a net that is not simulated",
        explanation: "Outputs of combinational cells that read at least one net that is not simulated. They are not simulated and take propagation from the nets that are. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0045,
        summary: "nets in or after a loop of combinational cells",
        explanation: "Outputs of combinational cells that are in a loop of combinational cells, or read one that is. A loop has no order of evaluation, so they are not simulated. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0046,
        summary: "outputs of cells with no usable function",
        explanation: "Nets driven by an output pin with no function in the library, or one that reads a state (a macro, a pad). They are not simulated. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0047,
        summary: "outputs of three-state pins",
        explanation: "Nets driven by a three-state output pin. They are not simulated. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: RPL0048,
        summary: "nets with no driver",
        explanation: "Nets with no driving pin that are no input port. They are not simulated. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0049,
        summary: "nets with more than one driver",
        explanation: "Nets driven by more than one output pin, or by an output pin and an input port. They are not simulated. The message gives the number and the first names. Severity: warning.",
    },
    CodeInfo {
        code: RPL0050,
        summary: "cell parts that read the state of a flop with no register",
        explanation: "Parts of cells (the leakage states, or the internal power of one pin) that read the state of a flop that no register of the trace is paired with. The replay cannot count them, so they take the probability model of the power report. The message gives the number of parts and the first instances (each once). Severity: note.",
    },
    CodeInfo {
        code: RPL0051,
        summary: "cell parts that read a pin that is not simulated",
        explanation: "Parts of cells that read a pin on no net or on a net that is not simulated (the clock network, the output of a cell that reads such a net, an unpaired port). The replay cannot count them, so they take the probability model of the power report. The message gives the number of parts and the first instances (each once). Severity: note.",
    },
    CodeInfo {
        code: RPL0052,
        summary: "cell parts that read a clock pin whose net carries no pulse",
        explanation: "Parts of cells that read a clock pin whose net the replay has no pulse for, or of a sequential cell whose clock is no plain rising clock pin. A net has a pulse when it is the sampling clock, a buffered copy of it, or the output of a clock gate for rising-edge registers whose enable is simulated. A clock that an inverter, a mux or a divider drives, a gate with an enable that is not simulated, a falling-edge flop, a latch and a flop with a second clock have none. These parts take the probability model. The message gives the number of parts and the first instances (each once). Severity: note.",
    },
    CodeInfo {
        code: RPL0053,
        summary: "cell parts larger than the counts read",
        explanation: "Parts of cells with a `when` condition or function over more than 12 variables, an output pin whose change would be shared over more than 12 pins, or beyond the 64 parts of a cell that the stored counts name. The counts do not read them, as the probability model does not read a condition of that size either. They take the probability model. The message gives the number of parts and the first instances (each once). Severity: note.",
    },
    CodeInfo {
        code: RPL0054,
        summary: "cell parts on an inout pin",
        explanation: "Internal power groups of an inout pin. The counts of an output pin and of an input pin do not apply to a pin that is both, so these parts take the probability model. The message gives the number of parts and the first instances (each once). Severity: note.",
    },
    CodeInfo {
        code: RPL0055,
        summary: "output changes with more than one decisive pin",
        explanation: "In some cycles an output of a combinational cell changed while more than one pin was decisive: more than one changed pin whose change alone changes the output at the new values of the others (or, when none does, more than one pin changed). The Liberty reference describes a cell for one input event, so it has no rule for this. The replay shares the energy of the change equally over the decisive pins, and each decisive pin that is a related pin of a group takes its share of that group. The message gives the number of such changes, the number of all output changes of the counted cells, and the first cells. Severity: note.",
    },
    CodeInfo {
        code: RPL0056,
        summary: "output changes no internal power group applies to",
        explanation: "In some cycles an output of a cell changed and no internal power group applies: no group names a decisive pin that caused the change with a condition that holds, and the pin has no default group for it. Such a change gives no internal power, as the library says none. The message gives the number of changes and the first cells. Severity: warning.",
    },
    CodeInfo {
        code: RPL0057,
        summary: "cell parts that read the state of a latch or of a clock gate",
        explanation: "Parts of cells that read the state of a latch, or of a clock gate whose enable the replay does not follow (a gate that is no latch-based gate for rising-edge registers, or whose enable pins are not all simulated). The replay cannot count them, so they take the probability model of the power report. The message gives the number of parts and the first instances (each once). Severity: note.",
    },
    CodeInfo {
        code: RPL0058,
        summary: "cell parts that read a clock pin on no net",
        explanation: "Parts of cells that read a clock pin that is on no net (an unconnected clock). The replay cannot count them, so they take the probability model of the power report. The message gives the number of parts and the first instances (each once). Severity: note.",
    },
    CodeInfo {
        code: RPL0059,
        summary: "output changes of sequential cells with an asynchronous clear or preset",
        explanation: "In some cycles the output of a sequential cell changed while its asynchronous clear or preset held, now or in the cycle before. The replay cannot tell such a change from one of the clock, so it counts it apart and gives it no internal power. The message gives the number of such changes and the first cells. Severity: note.",
    },
    CodeInfo {
        code: RPL0060,
        summary: "counts of the cells too many for 32 bit offsets",
        explanation: "The counts of the counted instances are more words than 32 bit offsets can address, so they cannot be stored. Replay a smaller design, or leave out the counts with `cell_counts = false`. The message gives the number of instances. Severity: error.",
    },
];
