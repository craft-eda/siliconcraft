//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// The share of nets whose activity is a default.
pub const DEFAULTED: Code = Code::note("PWR0001");
/// A cell output has no logic function.
pub const NO_FUNCTION: Code = Code::warning("PWR0002");
/// A cell function has more variables than the method evaluates.
pub const TOO_MANY_VARS: Code = Code::warning("PWR0003");
/// The activities of a component of nets with register feedback did not settle.
pub const NOT_SETTLED: Code = Code::warning("PWR0004");
/// Nets on a combinational loop.
pub const LOOP: Code = Code::warning("PWR0005");
/// No clock is defined, so the default input density is 0.
pub const NO_CLOCK: Code = Code::note("PWR0006");
/// A clock has no period.
pub const CLOCK_PERIOD: Code = Code::warning("PWR0007");
/// Cell inputs are not connected.
pub const UNCONNECTED: Code = Code::note("PWR0008");
/// A user activity is not valid.
pub const BAD_ACTIVITY: Code = Code::error("PWR0009");
/// A user activity names a net the design does not have.
pub const UNKNOWN_NET: Code = Code::error("PWR0010");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("PWR0011");
/// The design has more cell inputs than the arc tables hold.
pub const TOO_MANY_INPUTS: Code = Code::error("PWR0012");
/// A register or latch has no next-state or clock function.
pub const NO_SEQ_FUNCTION: Code = Code::warning("PWR0013");
/// A clock gate takes the default activity on its test enable.
pub const TEST_DEFAULT: Code = Code::note("PWR0014");
/// A clock has no duty in its waveform.
pub const CLOCK_DUTY: Code = Code::note("PWR0015");
/// Two clocks have their source on one net.
pub const CLOCK_SHARED: Code = Code::note("PWR0016");

/// A user activity names a net twice.
pub const DUPLICATE_NET: Code = Code::error("PWR0028");

/// The run takes one uniform activity for every net.
pub const UNIFORM: Code = Code::note("PWR0029");
/// The uniform activity has a value that is not valid.
pub const BAD_UNIFORM: Code = Code::error("PWR0030");

/// A library has no `nom_voltage`, so the switching power has no supply voltage.
pub const NO_VOLTAGE: Code = Code::error("PWR0017");
/// A cell has leakage states that no group covers and no cell leakage value.
pub const NO_LEAKAGE: Code = Code::note("PWR0018");
/// An output pin has an internal power group without `related_pin`.
pub const NO_RELATED_PIN: Code = Code::note("PWR0019");
// `PWR0020` (an internal power group has the table of one edge only) is retired and never
// reused: the build reports such a group once (`LB0123`), and the power analysis takes the
// energy of the missing edge as 0.
/// An output edge has no slew at the related pin.
pub const NO_SLEW: Code = Code::note("PWR0021");
/// A condition of a power group has more variables than the method evaluates.
pub const CONDITION_TOO_LARGE: Code = Code::note("PWR0022");
/// A condition of a power group reads a state variable of the cell.
pub const STATE_VARIABLE: Code = Code::note("PWR0023");
/// Instances of cells without Liberty data are left out of the power.
pub const NO_LIBERTY: Code = Code::note("PWR0025");
/// A condition of a power group reads an input pin the design does not connect.
pub const UNCONNECTED_PIN: Code = Code::note("PWR0026");
/// A pin of the clock network has no clock times, so its slew is 0.
pub const NO_CLOCK_TIMES: Code = Code::note("PWR0027");
/// A register has an asynchronous clear or preset on a net that takes the default activity.
pub const ASYNC_DEFAULT: Code = Code::note("PWR0024");

/// Entries of a SAIF file matched to nets.
pub const SAIF_MATCHED: Code = Code::note("PWR0031");
/// SAIF entries outside the scope.
pub const SAIF_OUTSIDE: Code = Code::note("PWR0032");
/// SAIF entries with no net in the netlist.
pub const SAIF_NO_NET: Code = Code::warning("PWR0033");
/// SAIF entries inside a library cell of the netlist that give no net.
pub const SAIF_CELL_INTERNAL: Code = Code::note("PWR0034");
/// Nets without a SAIF entry.
pub const SAIF_NET_NOT_IN_FILE: Code = Code::note("PWR0035");
/// SAIF entries for a net that another entry owns.
pub const SAIF_DUPLICATE: Code = Code::warning("PWR0036");
/// SAIF entries with TC and no T0 or T1.
pub const SAIF_TC_NO_TIMES: Code = Code::warning("PWR0037");
/// SAIF entries without TC.
pub const SAIF_NO_TC: Code = Code::warning("PWR0038");
/// SAIF entries whose times do not add up to the duration.
pub const SAIF_DURATION: Code = Code::warning("PWR0039");
/// SAIF entries with no time at a known value.
pub const SAIF_ALL_UNKNOWN: Code = Code::warning("PWR0040");
/// SAIF entries with a negative or not finite value.
pub const SAIF_BAD_VALUE: Code = Code::warning("PWR0041");
/// SAIF entries with time at X or Z.
pub const SAIF_UNKNOWN_TIME: Code = Code::note("PWR0042");
/// Glitch counts of the SAIF entries.
pub const SAIF_GLITCHES: Code = Code::note("PWR0043");
/// SAIF attributes that are not used.
pub const SAIF_UNUSED: Code = Code::note("PWR0044");
/// Annotated share of nets below the minimum.
pub const SAIF_SHARE_LOW: Code = Code::error("PWR0045");
/// SAIF file without a usable duration.
pub const SAIF_NO_DURATION: Code = Code::error("PWR0046");
/// SAIF file that holds no activity.
pub const SAIF_NOT_BACKWARD: Code = Code::error("PWR0047");
/// No SAIF entry under the scope.
pub const SAIF_SCOPE_EMPTY: Code = Code::error("PWR0048");
/// SAIF annotation names nets the design does not have.
pub const SAIF_STALE: Code = Code::warning("PWR0049");
/// Power uses a SAIF annotation.
pub const SAIF_IN_USE: Code = Code::note("PWR0050");

/// `io.read_saif` cannot write its list file.
pub const SAIF_LIST_OUT: Code = Code::error("PWR0051");
/// Minimum annotated share not valid.
pub const SAIF_BAD_SHARE: Code = Code::error("PWR0052");
/// SAIF entries that repeat the values of the entry that owns a net.
pub const SAIF_DUPLICATE_SAME: Code = Code::note("PWR0053");
/// SAIF entries that name an input pin of a cell of the netlist.
pub const SAIF_INPUT_PIN: Code = Code::note("PWR0054");
/// SAIF entries that name an output pin of a cell that drives no net.
pub const SAIF_PIN_NO_NET: Code = Code::note("PWR0055");
/// A SAIF file that gives activity to no net.
pub const SAIF_NONE_ANNOTATED: Code = Code::error("PWR0056");
/// A SAIF file that annotates less than half of the nets, with no minimum asked for.
pub const SAIF_LOW_SHARE: Code = Code::warning("PWR0057");
/// A module of the design is reached twice, so its nets have no one name.
pub const SAIF_SHARED_MODULE: Code = Code::error("PWR0058");
/// Nets of the design that share one name.
pub const SAIF_SHARED_NAME: Code = Code::note("PWR0059");
/// Nets with no entry that a module boundary joins to an annotated net.
pub const SAIF_JOINED: Code = Code::note("PWR0060");
/// The netlist changed since `io.read_saif`.
pub const SAIF_CHANGED: Code = Code::warning("PWR0061");
/// The density of an annotated clock net differs from the clock of the constraints.
pub const SAIF_CLOCK_MISMATCH: Code = Code::warning("PWR0062");
/// Two annotated nets of one flat net have different values.
pub const SAIF_ALIAS_CONFLICT: Code = Code::warning("PWR0063");
/// Supply nets in the match of a SAIF file.
pub const SAIF_SUPPLY: Code = Code::note("PWR0064");
/// Supply nets in the activity of `power.report`.
pub const SUPPLY_CONSTANT: Code = Code::note("PWR0065");

/// Signal bits of a waveform matched to nets.
pub const WAVE_MATCHED: Code = Code::note("PWR0066");
/// Signals of a waveform outside the scope.
pub const WAVE_OUTSIDE: Code = Code::note("PWR0067");
/// Signal bits of a waveform with no net in the netlist.
pub const WAVE_NO_NET: Code = Code::warning("PWR0068");
/// Signal bits of a waveform inside a library cell.
pub const WAVE_CELL_INTERNAL: Code = Code::note("PWR0069");
/// Signal bits of a waveform for an input pin of a cell.
pub const WAVE_INPUT_PIN: Code = Code::note("PWR0070");
/// Signal bits of a waveform for an output pin that drives no net.
pub const WAVE_PIN_NO_NET: Code = Code::note("PWR0071");
/// Signal bits of a waveform for a net that another signal owns.
pub const WAVE_DUPLICATE: Code = Code::warning("PWR0072");
/// Signal bits of a waveform that repeat the values of the owner of a net.
pub const WAVE_DUPLICATE_SAME: Code = Code::note("PWR0073");
/// Signal bits of a waveform with no time at a known value.
pub const WAVE_ALL_UNKNOWN: Code = Code::warning("PWR0074");
/// Signal bits of a waveform with no value in the window.
pub const WAVE_UNOBSERVED: Code = Code::warning("PWR0075");
/// Signals of a waveform of a kind the activity does not count.
pub const WAVE_UNCOUNTED: Code = Code::note("PWR0076");
/// Nets without a signal in the waveform.
pub const WAVE_NET_NO_SIGNAL: Code = Code::note("PWR0077");
/// Nets of the design that share a name, in the match of a waveform.
pub const WAVE_SHARED_NAME: Code = Code::note("PWR0078");
/// Nets with no signal joined to an annotated net, in the match of a waveform.
pub const WAVE_JOINED: Code = Code::note("PWR0079");
/// Supply nets in the match of a waveform.
pub const WAVE_SUPPLY: Code = Code::note("PWR0080");
/// Signal bits of a waveform with time at X or Z or with no value.
pub const WAVE_UNKNOWN_TIME: Code = Code::note("PWR0081");
/// Signal bits of a waveform with excursions through X or Z.
pub const WAVE_EXCURSIONS: Code = Code::note("PWR0082");
/// Signal bits of a waveform that are names of an aliased signal.
pub const WAVE_ALIAS: Code = Code::note("PWR0083");
/// Signal bits of a waveform that are bits of a vector signal.
pub const WAVE_MULTI_BIT: Code = Code::note("PWR0084");
/// Waveform that gives activity to no net.
pub const WAVE_NONE_ANNOTATED: Code = Code::error("PWR0085");
/// Annotated share of nets below the minimum, for a waveform.
pub const WAVE_SHARE_LOW: Code = Code::error("PWR0086");
/// Waveform that annotates less than half of the nets.
pub const WAVE_LOW_SHARE: Code = Code::warning("PWR0087");
/// No countable signal under the scope of a waveform.
pub const WAVE_SCOPE_EMPTY: Code = Code::error("PWR0088");
/// Window of a waveform of no length.
pub const WAVE_NO_WINDOW: Code = Code::error("PWR0089");
/// Waveform without a usable time scale.
pub const WAVE_NO_TIMESCALE: Code = Code::error("PWR0090");
/// A module of the design is reached more than once, in the match of a waveform.
pub const WAVE_SHARED_MODULE: Code = Code::error("PWR0091");
/// `io.read_waveform` cannot write its list file.
pub const WAVE_LIST_OUT: Code = Code::error("PWR0092");
/// Minimum annotated share of a waveform read not valid.
pub const WAVE_BAD_SHARE: Code = Code::error("PWR0093");
/// Waveform annotation names nets the design does not have.
pub const WAVE_STALE: Code = Code::warning("PWR0094");
/// The netlist changed since the waveform was read.
pub const WAVE_CHANGED: Code = Code::warning("PWR0095");
/// Power uses a waveform annotation.
pub const WAVE_IN_USE: Code = Code::note("PWR0096");
/// Annotated clock net with a density other than its clock, from a waveform.
pub const WAVE_CLOCK_MISMATCH: Code = Code::warning("PWR0097");
/// A read of activity replaced the annotation of an earlier read.
pub const ANNOTATION_REPLACED: Code = Code::note("PWR0098");
/// Entries of an activity source in a class that the source cannot reach.
pub const CLASS_UNREACHABLE: Code = Code::error("PWR0099");
/// Power uses a replay annotation.
pub const REPLAY_IN_USE: Code = Code::note("PWR0100");
/// Replay annotation names nets the design does not have.
pub const REPLAY_STALE: Code = Code::warning("PWR0101");
/// The netlist changed since the replay.
pub const REPLAY_CHANGED: Code = Code::warning("PWR0102");
/// Annotated clock net with a density other than its clock, from a replay.
pub const REPLAY_CLOCK_MISMATCH: Code = Code::warning("PWR0103");
/// A module of more than one instance, in the annotation of a replay.
pub const REPLAY_SHARED_MODULE: Code = Code::error("PWR0104");
/// Counts of a replay that do not fit the library cell.
pub const COUNTS_STALE: Code = Code::warning("PWR0105");
/// Counts of a replay for instances the design does not have.
pub const COUNTS_STALE_INSTS: Code = Code::warning("PWR0106");
/// The power taken from the counts of a replay.
pub const COUNTS_IN_USE: Code = Code::note("PWR0107");
/// Counts of a replay too many to read.
pub const COUNTS_TOO_LARGE: Code = Code::warning("PWR0108");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: DEFAULTED,
        summary: "Share of nets with a default activity",
        explanation: "Reports how many nets took the default activity of an input port (the \
                      knobs `power.input_activity` and `power.input_duty`) because nothing \
                      else sets their activity: input ports without a user value, undriven \
                      nets, the outputs of cells the method cannot evaluate, the outputs of \
                      registers that never change (the next state equals the stored state \
                      for every input: no stationary probability exists, so the output takes \
                      the probability `power.input_duty` and the density 0) and the nets \
                      behind a combinational loop. The message gives the count, the share of \
                      all nets and the number of nets of each source (default, clock, \
                      propagated, user, uniform, constant, annotated). Severity: note.",
    },
    CodeInfo {
        code: NO_FUNCTION,
        summary: "Cell output without a logic function",
        explanation: "The Liberty cell has an output pin without a `function` that is not a \
                      constant tie output, so its activity cannot be derived from its inputs. \
                      The net takes the default activity of an input port. The message names \
                      the first cell and the number of nets. Severity: warning.",
    },
    CodeInfo {
        code: TOO_MANY_VARS,
        summary: "Cell function too large for the activity method",
        explanation: "The logic function of a cell output, or the next-state or clock function \
                      of a register or latch, has more variables than the method evaluates \
                      exactly (12). The probability and the transition density need the \
                      function as a truth table, which grows with 2 to the power of the \
                      variables. The net takes the default activity of an input port. The \
                      message gives the count, the first cell and the function. \
                      Severity: warning.",
    },
    CodeInfo {
        code: NOT_SETTLED,
        summary: "Register activities did not settle",
        explanation: "The probabilities and densities of the nets of a component with \
                      register feedback still changed after `power.max_passes` sweeps, and \
                      the estimate of the distance to the fixed point of one of its nets (its \
                      last change times r / (1 - r), with r the larger of the last two ratios \
                      of its consecutive changes) is above the tolerance. The last sweep is \
                      kept. The message gives the number of \
                      components that did not settle and, for the worst, its size in nets, its \
                      estimated error and its sweeps. Severity: warning.",
    },
    CodeInfo {
        code: LOOP,
        summary: "Nets on a combinational loop",
        explanation: "Nets that lie on a combinational loop, or behind one, have no order in \
                      which their activity can be derived. They take the default activity of \
                      an input port. The message gives the count. Severity: warning.",
    },
    CodeInfo {
        code: NO_CLOCK,
        summary: "No clock for the default input activity",
        explanation: "The default input activity is given in transitions per clock cycle, and \
                      the constraints define no clock, so there is no period to turn it into a \
                      density. The default input density is 0. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_PERIOD,
        summary: "Clock without a period",
        explanation: "A clock has no finite period, so the toggle rate of its nets cannot be \
                      derived. Its source net is treated as a net without a clock. The message \
                      names the clock. Severity: warning.",
    },
    CodeInfo {
        code: UNCONNECTED,
        summary: "Cell inputs not connected",
        explanation: "Inputs of cells that a function reads are not connected to a net. They \
                      take the probability 0.5 and the density 0. The message gives the \
                      count. Severity: note.",
    },
    CodeInfo {
        code: BAD_ACTIVITY,
        summary: "Activity value not valid",
        explanation: "A user activity has a density that is negative or not finite, or a \
                      probability outside 0 to 1. The message names the net and the value. \
                      Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_NET,
        summary: "Activity for an unknown net",
        explanation: "A user activity names a net that is not a net of the flat design below \
                      the top module. The message gives the net identifier. Severity: error.",
    },
    CodeInfo {
        code: UNIFORM,
        summary: "Uniform activity in use",
        explanation: "The run takes one density and one probability for every net, with no \
                      propagation through the cells: a uniform activity. Nets of the clock \
                      network keep the activity of the fastest clock that reaches them, a \
                      net that is a constant stays one, a net with a user value keeps it, \
                      and a net whose activity a SAIF file gave keeps it. The message gives the density, the probability and the number of \
                      nets whose source is the uniform activity. Severity: note.",
    },
    CodeInfo {
        code: BAD_UNIFORM,
        summary: "Uniform activity not valid",
        explanation: "The uniform activity has a density that is negative or not finite, or a \
                      probability outside 0 to 1. The message gives the values. A value of \
                      one net of `activity` is `PWR0009`. Severity: error.",
    },
    CodeInfo {
        code: DUPLICATE_NET,
        summary: "Activity given twice for one net",
        explanation: "Two entries of the user activities name the same net, so there are two \
                      values for it and the run does not choose between them. The message \
                      gives the name of the net. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "No library set",
        explanation: "The design has no library set, so the logic functions of its cells are \
                      unknown and no activity can be derived. Load the libraries first. \
                      Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_INPUTS,
        summary: "Too many cell inputs",
        explanation: "The reads of all cells of the design, which give the order of the \
                      evaluation, are more than the 32-bit offsets of the arc tables hold \
                      (4294967295). Split the design. Severity: error.",
    },
    CodeInfo {
        code: NO_SEQ_FUNCTION,
        summary: "Register without a usable function",
        explanation: "A register or latch cell has no `next_state` or no `clocked_on` \
                      function, so its output cannot be derived. The output nets take the \
                      default activity of an input port. The message gives the count, the \
                      first cell and the missing function. A function with too many variables \
                      is `PWR0003`. Severity: warning.",
    },
    CodeInfo {
        code: TEST_DEFAULT,
        summary: "Clock gate with a default test enable",
        explanation: "The test enable of an integrated clock gate is an input that takes the \
                      default activity, with the probability `power.input_duty`, and the \
                      gated clock runs whenever the enable or the test enable is 1, so it \
                      runs at least that often whatever the enable is. Give the test enable a \
                      user activity or a constant. The message gives the number of gates and \
                      the first cell. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_DUTY,
        summary: "Clock waveform without a duty",
        explanation: "The waveform of a clock has fewer than two edges, or its first two \
                      edges are a whole period apart, so no duty can be derived from it. The \
                      clock takes the duty 0.5. The message names the clock. \
                      Severity: note.",
    },
    CodeInfo {
        code: CLOCK_SHARED,
        summary: "Two clocks on one source net",
        explanation: "Two clocks have their source on the same net. The net has the \
                      activity of the first clock. The message names both. Severity: note.",
    },
    CodeInfo {
        code: NO_VOLTAGE,
        summary: "Library without a supply voltage",
        explanation: "A library of a cell of the design has no `nom_voltage`, so the \
                      switching power, which is half the capacitance times the square of the \
                      supply voltage times the density, has no voltage to use. None is \
                      assumed. The message names the library. Severity: error.",
    },
    CodeInfo {
        code: NO_LEAKAGE,
        summary: "Leakage states without a value",
        explanation: "A cell has states that no `leakage_power` group covers and has neither \
                      a `cell_leakage_power` nor a library `default_cell_leakage_power` (or, \
                      with no group at all, no leakage data), so those states take 0 nW, the \
                      published default of the attribute (Liberty User Guide Volume 1, \
                      R-2020.09, p304 and p307). The message gives the number of evaluations \
                      and the first cell. Severity: note.",
    },
    CodeInfo {
        code: NO_RELATED_PIN,
        summary: "Output power group without related pin",
        explanation: "An `internal_power` group on an output pin has no `related_pin`, so \
                      no input slew belongs to it. It is counted once per transition of the \
                      output, times the probability of its `when` condition, at the input \
                      slew 0. The message gives the number of evaluations and the first \
                      cell. Severity: note.",
    },
    CodeInfo {
        code: NO_SLEW,
        summary: "Output edge without a slew",
        explanation: "The related pin of an internal power group has no slew for the edge \
                      that causes an output edge, neither from the timer nor from the \
                      design-rule check (which gives a slew to a pin that no launch reaches, \
                      such as the sink of an input with no input delay), for example a pin on \
                      a constant net. The edge is left out of the mean of the energy. A pair \
                      of group and related pin with no slew at either edge is left out of \
                      the shares of the output transitions, and the other pairs of its supply \
                      pin take them. The message gives the number of edges and the first \
                      cell. Severity: note.",
    },
    CodeInfo {
        code: CONDITION_TOO_LARGE,
        summary: "Power condition too large",
        explanation: "The `when` conditions of a cell or pin, with the function of the pin and \
                      after the output pins in them are replaced by their functions, name more \
                      than 12 variables, which the method does not evaluate. The leakage takes \
                      the cell value. The output transitions are shared between the related \
                      pins by their densities, each with the condition probability 1, and \
                      the sense of each related pin (negative unate or not) is kept. The \
                      message gives the number of evaluations and the first cell. \
                      Severity: note.",
    },
    CodeInfo {
        code: STATE_VARIABLE,
        summary: "Power condition reads a state no output pin carries",
        explanation: "A `when` condition or the function of a pin reads the internal state \
                      of a register or latch, whose probability is that of the net of an \
                      output pin whose function is the state (or its complement), with or \
                      without a net. The cell has no such output pin, so the state is taken \
                      as 0.5. The message gives the number of uses and the first cell. \
                      Severity: note.",
    },
    CodeInfo {
        code: NO_LIBERTY,
        summary: "Cells without Liberty data are left out",
        explanation: "Instances of cells that have no Liberty cell (fill and tap cells, made \
                      from the LEF alone) have no power data. They are left out of every group \
                      and of the voltage check. The message gives the number of instances and \
                      the first cell. Severity: note.",
    },
    CodeInfo {
        code: UNCONNECTED_PIN,
        summary: "Power condition reads an unconnected input",
        explanation: "A `when` condition (or the function of a pin) reads an input pin that \
                      the design does not connect, so no net gives its probability. It is \
                      taken as 0.5. The message gives the number of uses and the first cell. \
                      Severity: note.",
    },
    CodeInfo {
        code: NO_CLOCK_TIMES,
        summary: "Clock pins without clock times",
        explanation: "The related pin of an internal power group, or an input pin with \
                      internal power, is a pin of the clock network that has no propagated \
                      clock (a pin of an ideal clock), so the timer has no clock slew for it. \
                      The slew 0 is used, as the timer does for the clock-to-output arcs. A \
                      propagated clock gives its own slews. The message gives the number of \
                      uses and the first cell. Severity: note.",
    },
    CodeInfo {
        code: ASYNC_DEFAULT,
        summary: "Register with a default asynchronous control",
        explanation: "The asynchronous clear or preset of a register is an input that takes \
                      the default activity. The activity of the register output follows its \
                      clock and data and does not model the asynchronous control, as in the \
                      published methods: a reset that is released stays so, the usual case. \
                      Give the control a user activity or a constant to make the choice \
                      explicit. The message gives the number of registers and the first \
                      cell. Severity: note.",
    },
    CodeInfo {
        code: SAIF_MATCHED,
        summary: "Entries of a SAIF file matched to nets",
        explanation: "`io.read_saif` matched entries of the SAIF file to nets of the netlist, each by the first rule that found its net, tried in this order: the name of a `NET` entry, `bus_bit` (`base[index]` as bit `index` of the bus `base`), `port` (a `PORT` entry of the scope instance or of a module instance below it, to the net of the port of that name) and `driver_pin` (an entry that names an output pin of a cell of the netlist, to the net the pin drives). A `NET` entry that matched by its name has the label `escape` when the file wrote a backslash, else `divider` when the file separates names with another divider than `/`, else `flat` when the entry is in an instance and the netlist keeps the name as one name with a `/`, else `name`. The message gives the number of entries of each label and the first names with the net each gave activity to. Entries that are matched but not used have their own codes (`PWR0036` to `PWR0041`, `PWR0053`). Severity: note.",
    },
    CodeInfo {
        code: SAIF_OUTSIDE,
        summary: "SAIF entries outside the scope",
        explanation: "Entries of the SAIF file are in instances that are not the scope or below it, so they belong to something other than the netlist (a testbench, another module). They are left out. The message gives the number of entries and the first names. Severity: note.",
    },
    CodeInfo {
        code: SAIF_NO_NET,
        summary: "SAIF entries with no net in the netlist",
        explanation: "Entries of the SAIF file are under the scope, but no net of the design has their name by any rule and they are not inside a library cell of the netlist (`PWR0034`). The activity of these entries is not used. A name that the netlist reader dropped is such an entry: when an `assign` joins two nets, the reader keeps one name (`VLG0113`) and the other name is no net of the design, though a simulator writes both. The message gives the number of entries and the first names. A long list usually means a wrong scope. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_CELL_INTERNAL,
        summary: "SAIF entries inside a library cell",
        explanation: "Entries of the SAIF file are inside an instance that is a library cell of the netlist, and they are no pin of it that gives a net: the name is no pin of the cell, or it is an internal pin, or the entry is in an instance of the simulation model of the cell, at any depth below the cell instance (`u1/base/Y`). The netlist has no net of this kind. Entries for the pins of a cell have their own codes (`PWR0031` for an output pin, `PWR0054` for an input pin, `PWR0055` for an output pin with no net). The message gives the number of entries and the first names. Severity: note.",
    },
    CodeInfo {
        code: SAIF_NET_NOT_IN_FILE,
        summary: "Nets without a SAIF entry",
        explanation: "Nets of the design have no entry in the SAIF file under the scope, so they take their activity from the propagation, seeded with the annotated nets, and their source is `propagated` (or `default` for an input port or `clock` for a clock net). The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: SAIF_DUPLICATE,
        summary: "SAIF entries for a net that another entry owns",
        explanation: "More than one usable entry of the SAIF file reaches the same net (by name, by another rule, or as a port and a net) and they give different values. The first usable entry in the order of the walk owns the net (the nets of an instance, then its ports, then the instances below it); the later entries are left out. An entry that is not usable never owns a net. The message gives the number of entries and the first names with the net and the two densities. Duplicates with the same values are `PWR0053`. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_TC_NO_TIMES,
        summary: "SAIF entries with TC and no T0 or T1",
        explanation: "An entry of the SAIF file has a toggle count `TC` but lacks `T0` or `T1`, so the probability cannot be computed. The entry is not used and its net takes propagation. The message gives the number of entries and the first names. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_NO_TC,
        summary: "SAIF entries without TC",
        explanation: "An entry of the SAIF file has no toggle count `TC`, so no density can be computed. The entry is not used and its net takes propagation. The message gives the number of entries and the first names. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_DURATION,
        summary: "SAIF entries whose times do not add up to the duration",
        explanation: "For an entry of the SAIF file, `T0 + T1 + TX + TZ` is not the `DURATION` of the header (relative difference above 1e-6), so the entry does not describe the whole run. The entry is not used and its net takes propagation. The message gives the number of entries and the first names. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_ALL_UNKNOWN,
        summary: "SAIF entries with no time at a known value",
        explanation: "For an entry of the SAIF file, `T0 + T1` is 0: the net is at X or Z for the whole run, so the probability is undefined. The entry is not used and its net takes propagation. The message gives the number of entries and the first names. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_BAD_VALUE,
        summary: "SAIF entries with a negative or not finite value",
        explanation: "An entry of the SAIF file has a time or count that is negative or not finite. The reader refuses such a value in a file (`SAF0107`), so this arises only from a model built in code and not from a file. The entry is not used and its net takes propagation. The message gives the number of entries and the first names. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_UNKNOWN_TIME,
        summary: "SAIF entries with time at X or Z",
        explanation: "Entries of the SAIF file that are used have `TX` or `TZ` time. The probability is `T1 / (T0 + T1)`, the share of the time with a known value, so this time is left out of it, and it is not hidden: the count and the first names are reported, and the time is kept for each net. The density is `TC` over the duration. Severity: note.",
    },
    CodeInfo {
        code: SAIF_GLITCHES,
        summary: "Glitch counts of the SAIF entries",
        explanation: "Entries of the SAIF file that are used have `IG` or `TG` counts (inertial and transport glitch edges). They are kept per net and added up, and they are not added to the density: the density is `TC` over the duration. The message gives the totals and the number of entries with each. Severity: note.",
    },
    CodeInfo {
        code: SAIF_UNUSED,
        summary: "SAIF attributes that are not used",
        explanation: "Entries of the SAIF file that are used also have attributes that the activity does not use: `TB` (bus contention time), `IK` (the de-rating factor of glitches), state-dependent toggle attributes (`COND`) or path-dependent toggle attributes (`IOPATH`) of a port. The message gives the number of entries with each and the first names. Severity: note.",
    },
    CodeInfo {
        code: SAIF_SHARE_LOW,
        summary: "Annotated share of nets below the minimum",
        explanation: "The share of the nets of the design (every net of every module below the top, with its hierarchical name) that the SAIF file annotates is below `min_annotated_share` of `io.read_saif`, so the step fails and stores nothing. A net that a module boundary joins to an annotated net counts as annotated. The message gives the counts. Check the scope and the names, or lower the minimum. Severity: error.",
    },
    CodeInfo {
        code: SAIF_NO_DURATION,
        summary: "SAIF file without a usable duration",
        explanation: "The `DURATION` of the header of the SAIF file is 0 or not finite, so no toggle count can become a density. A header with no `DURATION` is refused by the reader (`SAF0105`). Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: SAIF_NOT_BACKWARD,
        summary: "SAIF file that holds no activity",
        explanation: "The file is a library forward or RTL forward SAIF file: it has directives or name mappings, no switching activity. Give the backward SAIF file of the simulation. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: SAIF_SCOPE_EMPTY,
        summary: "No SAIF entry under the scope",
        explanation: "No net or port entry of the SAIF file is in the instance `scope` or below it. The message lists some instances of the file. Give the instance path of the file that is the top of the netlist, written with the divider of the file. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: SAIF_STALE,
        summary: "SAIF annotation names nets the design does not have",
        explanation: "The annotation stored by `io.read_saif` names nets by their names. The netlist changed since the read and some of the names are not nets of the design any more, so those entries give nothing. The message gives the number of names and the first. The change itself is `PWR0061`. Read the SAIF file again. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_IN_USE,
        summary: "Power uses a SAIF annotation",
        explanation: "`power.report` takes the activity of the nets from the SAIF annotation stored by `io.read_saif`. The message gives the file, the scope, the number of nets annotated, and the nets whose `activity` values of the call replace the annotation (a user value wins). The other nets take propagation from the annotated nets. Severity: note.",
    },
    CodeInfo {
        code: SAIF_LIST_OUT,
        summary: "io.read_saif cannot write its list file",
        explanation: "The file that `list_out` of `io.read_saif` names cannot be created or written. The message gives the path and the reason of the system. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: SAIF_BAD_SHARE,
        summary: "Minimum annotated share not valid",
        explanation: "`min_annotated_share` of `io.read_saif` is not a number from 0 to 1. The message gives the value. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: SAIF_DUPLICATE_SAME,
        summary: "SAIF entries that repeat the values of the owner of a net",
        explanation: "More than one usable entry of the SAIF file reaches the same net and they give the same density and probability, as a writer does that lists a port as a net and as a port. The first usable entry owns the net; the later entries are left out and change nothing. Different values are `PWR0036`. The message gives the number of entries and the first names with the net. Severity: note.",
    },
    CodeInfo {
        code: SAIF_INPUT_PIN,
        summary: "SAIF entries for an input pin of a cell",
        explanation: "Entries of the SAIF file name an input pin of a library cell of the netlist, as a file does that gives the activity on the pins of every cell. They are left out: the net of an input pin is the net its driver drives, and the entry of the driver pin (or of the net) gives its activity. The message gives the number of entries and the first names. Severity: note.",
    },
    CodeInfo {
        code: SAIF_PIN_NO_NET,
        summary: "SAIF entries for an output pin that drives no net",
        explanation: "Entries of the SAIF file name an output pin of a library cell of the netlist that is connected to no net, so the activity has no net to go to. They are left out. The message gives the number of entries and the first names. Severity: note.",
    },
    CodeInfo {
        code: SAIF_NONE_ANNOTATED,
        summary: "SAIF file that gives activity to no net",
        explanation: "No entry of the SAIF file under the scope gives usable activity to a net of the netlist, so the step fails and stores nothing. The message gives the entries under the scope by class, with the first names of each. A wrong scope or names the rules do not match are the usual causes. Severity: error.",
    },
    CodeInfo {
        code: SAIF_LOW_SHARE,
        summary: "SAIF file that annotates less than half of the nets",
        explanation: "Less than half of the nets of the design are annotated by the SAIF file (a net that a module boundary joins to an annotated net counts as annotated) and `min_annotated_share` was not given, so the step succeeds and the report says so. The rest takes propagation. Give `min_annotated_share` to make a low share an error. The message gives the counts. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_SHARED_MODULE,
        summary: "A module of the design is reached more than once",
        explanation: "A module has more than one instance, so its nets have more than one hierarchical name and the SAIF file cannot be matched to them. Run the `uniquify` stage of `synthesize` first. The message names the first instance and the module. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: SAIF_SHARED_NAME,
        summary: "Nets of the design that share a name",
        explanation: "Two or more nets of the design have the same hierarchical name (an escaped scalar `x[1]` and the bit 1 of the bus `x`, or a net of a module and a net with the same flat name). A SAIF file names them alike, so only the first net in design order can take an entry; the others are not matched. The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: SAIF_JOINED,
        summary: "Nets with no entry joined to an annotated net",
        explanation: "Nets of the design have no usable entry of their own in the SAIF file, but a module boundary joins them to a net that is annotated (a pin of a module instance and the port of its module are one net). They take the activity of that net. The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: SAIF_CHANGED,
        summary: "The netlist changed since the SAIF file was read",
        explanation: "The fingerprint of the netlist (the names of the nets, and for every pin its instance, the master of the instance, its name and its net) that `io.read_saif` stored differs from the one of the netlist now, so the annotation, which names nets, may give activity to a net that is driven differently, and nets created since have no entry. The message gives the number of nets then and now and the number of names that are no nets any more (`PWR0049`). Read the SAIF file again. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_CLOCK_MISMATCH,
        summary: "Annotated clock net with a density other than its clock",
        explanation: "A net that is the source of a clock of the constraints is annotated by a SAIF file, and its density differs from `2 / period` of that clock by more than 10 percent. The annotated value is used, as for every net, but the simulation then ran at another clock than the constraints, and the nets with no entry, the input defaults and the slews use the constraints. The message gives the clock, the measured and the constraint density and their ratio. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_ALIAS_CONFLICT,
        summary: "Annotated nets of one flat net with different values",
        explanation: "Two annotated nets that a module boundary joins into one flat net have different densities or probabilities. The one with the higher net ID is used. The message gives the number of flat nets, each counted once however many nets it joins, and the first names. Severity: warning.",
    },
    CodeInfo {
        code: SAIF_SUPPLY,
        summary: "Supply nets in the SAIF match",
        explanation: "Nets of the design are supply nets: a library cell has a supply pin on them and no signal pin of a library cell is on them (the nets `VDD` and `VSS` that a flow adds). A supply net carries no activity and no switching power, so it needs no entry: it is left out of the share of annotated nets and of the pins counted for it. A usable entry that names it still annotates it, and then it is no supply net of this class. The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: SUPPLY_CONSTANT,
        summary: "Supply nets in the activity",
        explanation: "Nets of the design are supply nets: a library cell has a supply pin on them and no signal pin of a library cell is on them. `power.report` gives them density 0 and the probability 1 for a power pin (0 for a ground pin), with the source `constant`, so they do not count as nets that took the default input activity and they carry no switching power. A value of `activity` or of an activity annotation (a SAIF file or a waveform) on such a net wins. The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_MATCHED,
        summary: "Signal bits of a waveform matched to nets",
        explanation: "`io.read_waveform` matched the bits of the signals of the trace under the scope to nets of the netlist, each by the first rule that found its net, tried in this order: the name (`name`, `flat` for a net whose name the netlist keeps as one name with a `/`, `escape` for a name the file spells as an escaped identifier), `bus_bit` (`base[index]` as bit `index` of the bus `base`) and `driver_pin` (a signal in the scope of a cell of the netlist that names an output pin of the cell, to the net the pin drives). The message gives the number of signal bits of each label and the first names with the net each gave activity to. Bits that are matched but not used have their own codes (`PWR0072`, `PWR0073`, `PWR0074`, `PWR0075`). Severity: note.",
    },
    CodeInfo {
        code: WAVE_OUTSIDE,
        summary: "Signals of a waveform outside the scope",
        explanation: "Signals of the trace are in scopes that are not the scope of `io.read_waveform` or below it, so they belong to something other than the netlist (a testbench, another module). They are left out and never read. The count is in bits (a signal that is not a bit vector counts as one). The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_NO_NET,
        summary: "Signal bits of a waveform with no net in the netlist",
        explanation: "Bits of signals of the trace are under the scope, but no net of the design has their name by any rule and they are not inside a library cell of the netlist (`PWR0069`). Their activity is not used. A name that the netlist reader dropped is such a bit: when an `assign` joins two nets, the reader keeps one name (`VLG0113`) and the other name is no net of the design, though a simulator writes both. The message gives the number of signal bits and the first names. A long list usually means a wrong scope. Severity: warning.",
    },
    CodeInfo {
        code: WAVE_CELL_INTERNAL,
        summary: "Signal bits of a waveform inside a library cell",
        explanation: "Bits of signals of the trace are inside a scope that is a library cell of the netlist, and they are no pin of it that gives a net: the name is no pin of the cell, or it is an internal pin, or the signal is in a scope of the simulation model of the cell, at any depth below the cell instance. The netlist has no net of this kind. Signals for the pins of a cell have their own codes (`PWR0066` for an output pin, `PWR0070` for an input pin, `PWR0071` for an output pin with no net). The message gives the number of signal bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_INPUT_PIN,
        summary: "Signal bits of a waveform for an input pin of a cell",
        explanation: "Bits of signals of the trace name an input pin of a library cell of the netlist, as a trace does that dumps the pins of every cell. They are left out: the net of an input pin is the net its driver drives, and the signal of the driver pin (or of the net) gives its activity. The message gives the number of signal bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_PIN_NO_NET,
        summary: "Signal bits of a waveform for an output pin that drives no net",
        explanation: "Bits of signals of the trace name an output pin of a library cell of the netlist that is connected to no net, so the activity has no net to go to. They are left out. The message gives the number of signal bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_DUPLICATE,
        summary: "Signal bits of a waveform for a net that another signal owns",
        explanation: "More than one usable signal bit of the trace reaches the same net (by name or by another rule) and they give different values. The first usable bit in the order of the trace (the scopes and their signals in the order of the file, each vector from its least significant bit) owns the net; the later bits are left out. A bit that is not usable never owns a net. The message gives the number of signal bits and the first names with the net and the two densities. Duplicates with the same values are `PWR0073`. Severity: warning.",
    },
    CodeInfo {
        code: WAVE_DUPLICATE_SAME,
        summary: "Signal bits of a waveform that repeat the values of the owner of a net",
        explanation: "More than one usable signal bit of the trace reaches the same net and they give the same density and probability, as a simulator does that dumps a net in the scope of its module and in the scope of a cell that it drives. The first usable bit owns the net; the later bits are left out and change nothing. Different values are `PWR0072`. The message gives the number of signal bits and the first names with the net. Severity: note.",
    },
    CodeInfo {
        code: WAVE_ALL_UNKNOWN,
        summary: "Signal bits of a waveform with no time at a known value",
        explanation: "For a bit of a signal of the trace, the time at 0 and the time at 1 in the window are both 0 though the trace has values for it: the bit is at X or Z for the whole window, so the probability is undefined. The bit is not used and its net takes propagation. A bit with no value at all in the window is `PWR0075`. The message gives the number of signal bits and the first names. Severity: warning.",
    },
    CodeInfo {
        code: WAVE_UNOBSERVED,
        summary: "Signal bits of a waveform with no value in the window",
        explanation: "A bit of a signal of the trace has no value in the window: its first value is after the end of the window, or the dump is off for the whole window, or the trace does not cover the window. Unobserved time is not X time, and the bit is not used; its net takes propagation. The message gives the number of signal bits and the first names. Severity: warning.",
    },
    CodeInfo {
        code: WAVE_UNCOUNTED,
        summary: "Signals of a waveform of a kind the activity does not count",
        explanation: "Signals of the trace under the scope are real numbers, strings or events, which have no value at 0 or 1 and no toggle of a bit, so the activity does not count them (`WAV0108` to `WAV0110` count them in the whole file). They are left out and each is one entry. The message gives the number and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_NET_NO_SIGNAL,
        summary: "Nets without a signal in the waveform",
        explanation: "Nets of the design have no signal in the trace under the scope, so they take their activity from the propagation, seeded with the annotated nets, and their source is `propagated` (or `default` for an input port or `clock` for a clock net). The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_SHARED_NAME,
        summary: "Nets of the design that share a name, in the match of a waveform",
        explanation: "Two or more nets of the design have the same hierarchical name (an escaped scalar `x[1]` and the bit 1 of the bus `x`, or a net of a module and a net with the same flat name). A trace names them alike, so only the first net in design order can take a signal; the others are not matched. The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_JOINED,
        summary: "Nets with no signal joined to an annotated net, in the match of a waveform",
        explanation: "Nets of the design have no usable signal of their own in the trace, but a module boundary joins them to a net that is annotated (a pin of a module instance and the port of its module are one net). They take the activity of that net. The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_SUPPLY,
        summary: "Supply nets in the match of a waveform",
        explanation: "Nets of the design are supply nets: a library cell has a supply pin on them and no signal pin of a library cell is on them (the nets `VDD` and `VSS` that a flow adds). A supply net carries no activity and no switching power, so it needs no signal: it is left out of the share of annotated nets and of the pins counted for it. A usable signal that names it still annotates it, and then it is no supply net of this class. The message gives the number of nets and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_UNKNOWN_TIME,
        summary: "Signal bits of a waveform with time at X or Z or with no value",
        explanation: "Signal bits of the trace that are used have time at X, at Z, or with no value (before their first value, or while the dump is off). The probability is `T1 / (T0 + T1)`, the share of the observed time with a known value, so this time is left out of it, and it is not hidden: the count and the first names are reported, and the time is kept for each net. Unobserved time is counted with the unknown time and is not X. The density is the toggles over the length of the window. Severity: note.",
    },
    CodeInfo {
        code: WAVE_EXCURSIONS,
        summary: "Signal bits of a waveform with excursions through X or Z",
        explanation: "Signal bits of the trace that are used went to X or Z and came back to the value they left (0, X, 0). This is no toggle: a change from 0 to 1 across X or Z counts as one toggle, a return to the same value counts as none. The excursions are kept per net and added up, are not glitches (a trace of values cannot show glitch edges) and are not added to the density. The message gives the number of signal bits, the total and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_ALIAS,
        summary: "Signal bits of a waveform that are names of an aliased signal",
        explanation: "Signals of the trace share one identifier with other bit vector signals, under the scope or not (a net dumped in several scopes: the port of a module and the net of its parent). The simulator writes the values once. Each name is matched on its own and keeps its own net, so aliased names of different nets give both nets the same values; names of the same net are duplicates (`PWR0073`). The message gives the number of used signal bits whose signal has another name and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_MULTI_BIT,
        summary: "Signal bits of a waveform that are bits of a vector signal",
        explanation: "Signals of the trace under the scope are vectors, and their bits are matched to nets as the bits `name[index]` of a bus of the netlist, each on its own (a vector that is no bus of the netlist has a bit with no net, `PWR0068`). The message gives the number of used signal bits of vectors and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAVE_NONE_ANNOTATED,
        summary: "Waveform that gives activity to no net",
        explanation: "No signal bit of the trace under the scope gives usable activity to a net of the netlist, so the step fails and stores nothing. The message gives the signal bits under the scope by class, with the first names of each. A wrong scope, a window the trace does not cover, or names the rules do not match are the usual causes. Severity: error.",
    },
    CodeInfo {
        code: WAVE_SHARE_LOW,
        summary: "Annotated share of nets below the minimum, for a waveform",
        explanation: "The share of the nets of the design (every net of every module below the top, with its hierarchical name) that the trace annotates is below `min_annotated_share` of `io.read_waveform`, so the step fails and stores nothing. A net that a module boundary joins to an annotated net counts as annotated. The message gives the counts. Check the scope and the names, or lower the minimum. Severity: error.",
    },
    CodeInfo {
        code: WAVE_LOW_SHARE,
        summary: "Waveform that annotates less than half of the nets",
        explanation: "Less than half of the nets of the design are annotated by the trace (a net that a module boundary joins to an annotated net counts as annotated) and `min_annotated_share` was not given, so the step succeeds and the report says so. The rest takes propagation. Give `min_annotated_share` to make a low share an error. The message gives the counts. Severity: warning.",
    },
    CodeInfo {
        code: WAVE_SCOPE_EMPTY,
        summary: "No countable signal under the scope of a waveform",
        explanation: "The scope of `io.read_waveform` exists in the trace, but no signal under it is a bit vector, so there is nothing to count. The message gives the number of signals of other kinds. Give the scope of the netlist in the trace, with `/` between the names. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: WAVE_NO_WINDOW,
        summary: "Window of a waveform of no length",
        explanation: "The window of `io.read_waveform` starts and ends at the same time (`begin` equals `end`, or the trace ends where the window starts), so no toggle count can become a density. Give a `begin` below the `end`. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: WAVE_NO_TIMESCALE,
        summary: "Waveform without a usable time scale",
        explanation: "The trace has no time scale (`WAV0106`), or its tick is not a whole number of femtoseconds that fits in 64 bits, so no count of toggles can become a density per ns and no default is taken. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: WAVE_SHARED_MODULE,
        summary: "A module of the design is reached more than once, in the match of a waveform",
        explanation: "A module has more than one instance, so its nets have more than one hierarchical name and the trace cannot be matched to them. Run the `uniquify` stage of `synthesize` first. The message names the first instance and the module. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: WAVE_LIST_OUT,
        summary: "io.read_waveform cannot write its list file",
        explanation: "The file that `list_out` of `io.read_waveform` names cannot be created or written. The message gives the path and the reason of the system. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: WAVE_BAD_SHARE,
        summary: "Minimum annotated share of a waveform read not valid",
        explanation: "`min_annotated_share` of `io.read_waveform` is not a number from 0 to 1. The message gives the value. Nothing is stored. Severity: error.",
    },
    CodeInfo {
        code: WAVE_STALE,
        summary: "Waveform annotation names nets the design does not have",
        explanation: "The annotation stored by `io.read_waveform` names nets by their names. The netlist changed since the read and some of the names are not nets of the design any more, so those entries give nothing. The message gives the number of names and the first. The change itself is `PWR0095`. Read the trace again. Severity: warning.",
    },
    CodeInfo {
        code: WAVE_CHANGED,
        summary: "The netlist changed since the waveform was read",
        explanation: "The fingerprint of the netlist (the names of the nets, and for every pin its instance, the master of the instance, its name and its net) that `io.read_waveform` stored differs from the one of the netlist now, so the annotation, which names nets, may give activity to a net that is driven differently, and nets created since have no signal. The message gives the number of nets then and now and the number of names that are no nets any more (`PWR0094`). Read the trace again. Severity: warning.",
    },
    CodeInfo {
        code: WAVE_IN_USE,
        summary: "Power uses a waveform annotation",
        explanation: "`power.report` takes the activity of the nets from the annotation stored by `io.read_waveform`. The message gives the file, the scope, the number of nets annotated, and the nets whose `activity` values of the call replace the annotation (a user value wins). The other nets take propagation from the annotated nets. Severity: note.",
    },
    CodeInfo {
        code: WAVE_CLOCK_MISMATCH,
        summary: "Annotated clock net with a density other than its clock, from a waveform",
        explanation: "A net that is the source of a clock of the constraints is annotated by a trace, and its density differs from `2 / period` of that clock by more than 10 percent. The annotated value is used, as for every net, but the simulation then ran at another clock than the constraints, and the nets with no signal, the input defaults and the slews use the constraints. The message gives the clock, the measured and the constraint density and their ratio. Severity: warning.",
    },
    CodeInfo {
        code: ANNOTATION_REPLACED,
        summary: "A read of activity replaced the annotation of an earlier read",
        explanation: "A design holds one activity annotation. `io.read_saif`, `io.read_waveform` or `power.replay` stored a new one and replaced the one an earlier read stored. The message names the replaced file and its kind (SAIF, waveform or replay) and the new file. Severity: note.",
    },
    CodeInfo {
        code: CLASS_UNREACHABLE,
        summary: "Entries of an activity source in a class it cannot reach",
        explanation: "The match of an activity source counted entries in a class that the source cannot give: a SAIF file has no signal of an uncounted kind and no time with no value, and a waveform has no ports, no divider and no times that do not add up. The cause is a fault of the program, not of the file. The step fails and stores nothing, so that no entry is left out of the report. The message gives the number of entries, the class and the first names. Severity: error.",
    },
    CodeInfo {
        code: REPLAY_IN_USE,
        summary: "Power uses a replay annotation",
        explanation: "`power.report` takes the activity of the nets from the annotation stored by `power.replay`: the toggles and the time at 1 of every net the replay simulated (source `simulated`). The message gives the trace, the scope, the number of nets simulated, and the nets whose `activity` values of the call replace them (a user value wins). The other nets take propagation from the simulated nets. Severity: note.",
    },
    CodeInfo {
        code: REPLAY_STALE,
        summary: "Replay annotation names nets the design does not have",
        explanation: "The annotation stored by `power.replay` names nets by their names. The netlist changed since the replay and some of the names are not nets of the design any more, so those entries give nothing. The message gives the number of names and the first. The change itself is `PWR0102`. Replay the trace again. Severity: warning.",
    },
    CodeInfo {
        code: REPLAY_CHANGED,
        summary: "The netlist changed since the replay",
        explanation: "The fingerprint of the netlist that `power.replay` stored differs from the one of the netlist now, so the annotation, which names nets, may give activity to a net that is driven differently, and nets created since take propagation. The message gives the number of nets then and now and the number of names that are no nets any more (`PWR0101`). Replay the trace again. Severity: warning.",
    },
    CodeInfo {
        code: REPLAY_CLOCK_MISMATCH,
        summary: "Annotated clock net with a density other than its clock, from a replay",
        explanation: "A net that is the source of a clock of the constraints has an entry in the annotation stored by `power.replay`, and its density differs from `2 / period` of that clock by more than 10 percent. The entry is used, as for every net, but the replay ran at another clock than the constraints, and the nets with no entry, the input defaults and the slews use the constraints. The message gives the clock, the density of the replay and the constraints and their ratio. Severity: warning.",
    },
    CodeInfo {
        code: REPLAY_SHARED_MODULE,
        summary: "A module of more than one instance, in the annotation of a replay",
        explanation: "A module of the design is instantiated more than once, so its nets have no one hierarchical name and the annotation of `power.replay`, which names nets, would give one name to several nets. Run the `uniquify` stage of `synthesize` first. The message names the module, the count and the first instance. Severity: error.",
    },
    CodeInfo {
        code: COUNTS_STALE,
        summary: "Counts of a replay that do not fit the library cell",
        explanation: "The counts that `power.replay` stored for an instance were made for another library cell, or for the same cell with another layout of its parts (the groups, pins and their order), than the library of the report has: the key of the cell and its layout does not match, or the counts do not fill the parts they name. They are not used and the instance takes the probability model. The message gives the number of such instances. Replay the trace again with the library of the report. Severity: warning.",
    },
    CodeInfo {
        code: COUNTS_STALE_INSTS,
        summary: "Counts of a replay for instances the design does not have",
        explanation: "The annotation of `power.replay` holds counts for instances by name, and the design has no instance of that name in its top module any more (a netlist edit since the replay). Those counts give nothing. The change itself is `PWR0102`. The message gives the number of names and the first. Replay the trace again. Severity: warning.",
    },
    CodeInfo {
        code: COUNTS_IN_USE,
        summary: "The power taken from the counts of a replay",
        explanation: "`power.report` took the leakage of some instances from the cycles each state held, and the internal power of some pins from the number of edges each group applied to, as a replay counted them, instead of from probabilities of independent inputs. The message gives the number of instances and the leakage and internal power from counts in the first scenario; the power by group is in the output of `power.report`, and the rest of the power takes the probability model. Severity: note.",
    },
    CodeInfo {
        code: COUNTS_TOO_LARGE,
        summary: "Counts of a replay too many to read",
        explanation: "The counts that `power.replay` stored are more words than 32 bit offsets can address, so none of them is used and every part takes the probability model. The message gives the number of words. Replay a smaller design or leave out the counts with `cell_counts = false`. Severity: warning.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn power_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid(), "{s}");
            assert!(s.starts_with("PWR"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            let sev = format!("{:?}", c.severity()).to_lowercase();
            let want = format!("Severity: {sev}.");
            assert!(c.explanation.ends_with(&want), "{s}");
        }
        // PWR0001 to PWR0108 with no gap, except the retired `PWR0020`.
        assert_eq!(CODES.len(), 107);
        for n in (1..=108).filter(|&n| n != 20) {
            assert!(
                seen.contains(&format!("PWR{n:04}")),
                "PWR{n:04} not registered"
            );
        }
        assert!(!seen.contains("PWR0020"), "PWR0020 is retired");
    }
}
