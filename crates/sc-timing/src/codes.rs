//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// A step times one scenario of a design that has more (the prefix is the one of the command
/// crates, which raise it through `ctx::note_first_scenario`).
pub const STEP_ONE_SCENARIO: Code = Code::note("APP1426");
/// An internal invariant of the timer is broken.
pub const INVARIANT: Code = Code::error("TIM0001");
// `TIM0002` (the timer state belongs to another design generation) is retired and never reused:
// the timer syncs with the change log and no read can see another generation.
/// An input element count does not fit its build address range.
pub const BUILD_COUNT_OVERFLOW: Code = Code::error("TIM0003");
/// A pin of a net has no location under `timing.wire = steiner`.
pub const PIN_UNPLACED: Code = Code::error("TIM0401");
// `TIM0402` (FLUTE lookup table data) is retired and never reused: it is `STN0001` of `sc-steiner`.
/// A routing layer in use has no resistance, no capacitance or no direction.
pub const LAYER_NO_RC: Code = Code::error("TIM0403");
/// `timing.wire = steiner` was set and the design is not placed.
pub const WIRE_NOT_PLACED: Code = Code::error("TIM0404");
/// Nets whose pi model was not usable were timed as lumped capacitance.
pub const PI_FALLBACK: Code = Code::note("TIM0405");
/// Nets whose effective-capacitance solve did not give a usable value were timed as lumped
/// capacitance.
pub const CEFF_FALLBACK: Code = Code::note("TIM0406");
/// Sinks whose waveform solve did not give a usable value were timed at their Elmore delay.
pub const SINK_FALLBACK: Code = Code::note("TIM0407");
/// The routing layers in use have no layer of one direction.
pub const NO_DIRECTION_LAYER: Code = Code::error("TIM0408");
/// The effective-capacitance solve of some nets did not converge in the configured steps.
pub const CEFF_NO_CONVERGE: Code = Code::note("TIM0409");
/// The delay table has no value at a load of the effective-capacitance solve.
pub const CEFF_NO_TABLE: Code = Code::note("TIM0410");
/// A placement overlay does not belong to the design the timer reads.
pub const OVERLAY_STALE: Code = Code::error("TIM0411");
// `TIM0412` (an explicit wire RC with a layer count) is retired and never reused: `TIM0418` is
// an explicit wire RC with a layer range.
/// The resistance or the capacitance of the wire RC of one kind of net is set without the other.
pub const WIRE_RC_HALF: Code = Code::error("TIM0413");
/// A wire RC knob is negative but not -1.
pub const WIRE_RC_RANGE: Code = Code::error("TIM0414");
/// A layer range knob has neither none nor two names.
pub const LAYER_RANGE_COUNT: Code = Code::error("TIM0415");
/// A layer range knob names a layer that is not a routing layer of the library.
pub const LAYER_RANGE_UNKNOWN: Code = Code::error("TIM0416");
/// The lowest layer of a layer range knob is above its highest.
pub const LAYER_RANGE_ORDER: Code = Code::error("TIM0417");
/// A wire RC value and a layer range are both set for one kind of net.
pub const WIRE_RC_AND_RANGE: Code = Code::error("TIM0418");
/// High-fanout nets have the strip bound of their wire instead of a Steiner tree.
pub const WIRE_BOUND: Code = Code::note("TIM0419");
/// The driving-point waveform of the effective-capacitance model could not be measured.
pub const DRIVER_WAVE: Code = Code::note("TIM0420");
/// Nets are timed with the buffered-net model.
pub const BUFFERED_NETS: Code = Code::note("TIM0421");
pub const BUFFERED_NONE: Code = Code::note("TIM0443");
/// Sinks behind a driver with no usable driver resistance: the driving point is the ramp.
pub const DRIVE_RES: Code = Code::note("TIM0422");
/// Nets have a stored RC network that does not reach all their pins.
pub const STORED_RC_UNUSABLE: Code = Code::note("TIM0423");
/// How many nets are timed with stored parasitics and how many with the estimate.
pub const PARASITICS_USED: Code = Code::note("TIM0424");
/// Arcs and output edges whose library has no CCS current waveform for them.
pub const WAVE_NO_CCS: Code = Code::note("TIM0425");
/// Arcs and output edges whose CCS current vectors do not reach the rail.
pub const WAVE_CCS_RAIL: Code = Code::note("TIM0426");
/// Arcs and output edges whose CCS reference times differ across loads or are negative.
pub const WAVE_CCS_REFERENCE: Code = Code::note("TIM0427");
/// Arcs and output edges whose CCS vectors are not on the axes of the delay tables.
pub const WAVE_CCS_AXES: Code = Code::note("TIM0428");
/// Arcs and output edges whose fitted driver has no solution at a grid point of the tables.
pub const WAVE_FIT_NO_SOLUTION: Code = Code::note("TIM0429");
/// Nets whose driver arc has no waveform for the edge: timed with the effective capacitance model.
pub const WAVE_NO_WAVE: Code = Code::note("TIM0430");
/// Nets whose waveform solve left the slew axis or the levels of the waveform: timed with the effective capacitance model.
pub const WAVE_OUT_OF_RANGE: Code = Code::note("TIM0431");
/// Nets whose waveform solve did not converge: timed with the effective capacitance model.
pub const WAVE_NO_CONVERGE: Code = Code::note("TIM0432");
/// Nets whose driver pin has thresholds that a waveform cannot use: timed with the effective capacitance model.
pub const WAVE_THRESHOLDS: Code = Code::note("TIM0434");
/// Nets whose driver gives no driving-point waveform for the sinks: they see the ramp behind the driver resistance.
pub const WAVE_SHAPE: Code = Code::note("TIM0435");
/// Nets whose waveform solve read the load axis below its first point and continued it.
pub const WAVE_BELOW: Code = Code::note("TIM0436");
/// Nets whose waveform solve read the load axis above its last point and continued it.
pub const WAVE_ABOVE: Code = Code::note("TIM0437");
/// Nets whose continuation of the load axis is no waveform: timed with the effective capacitance model.
pub const WAVE_EXTRAPOLATION: Code = Code::note("TIM0438");
/// Nets whose waveform solve read the slew axis below its first point and continued it.
pub const WAVE_SLEW_BELOW: Code = Code::note("TIM0439");
/// Nets whose waveform solve read the slew axis above its last point and continued it.
pub const WAVE_SLEW_ABOVE: Code = Code::note("TIM0440");
/// Nets whose continuation of the slew axis is no waveform: timed with the effective capacitance model.
pub const WAVE_SLEW_EXTRAPOLATION: Code = Code::note("TIM0441");
/// The kit of the library has no table of the wire capacitance by net length: signal wires take
/// the mean of the routing layers.
pub const WIRE_C_NO_TABLE: Code = Code::note("TIM0442");
// `TIM0444` to `TIM0447` (a resistance of signal nets by length: given twice, a malformed row,
// without a capacitance, with a layer range) are retired and never reused: the resistance of
// signal wires comes per segment from the layers of the library.
/// `timing.pd_degree` or `timing.pd_alpha` is set and the estimate is the minimum-length tree,
/// which does not read it.
pub const PD_UNREAD: Code = Code::note("TIM0448");
/// The signal nets take no detour factor: the kit has none and the knob gives none.
pub const WIRE_NO_DETOUR: Code = Code::note("TIM0449");
/// A row of the detour factor of signal nets by sink count is malformed.
pub const WIRE_DETOUR_ROW: Code = Code::error("TIM0450");
/// The kit table gives the capacitance and the routing layers give no mean for a wire without
/// a net length, which takes the last row of the table.
pub const WIRE_C_NO_LAYER_MEAN: Code = Code::note("TIM0451");
/// The capacitance per um of signal nets takes no rise with the wire density: no slope is set.
pub const WIRE_NO_SLOPE: Code = Code::note("TIM0452");
/// The slope of the capacitance over the wire density is below 0 or not finite.
pub const WIRE_SLOPE: Code = Code::error("TIM0453");
/// A slope of the capacitance over the wire density is set and the tile of its map is not.
pub const WIRE_TILE: Code = Code::error("TIM0454");
/// Nets have a stored RC network with a loop of resistors, timed with its moments on the whole
/// network.
pub const STORED_RC_LOOP: Code = Code::note("TIM0455");
/// Cut layers of the via stacks of the signal wires have no resistance and count 0.
pub const VIA_NO_R: Code = Code::warning("TIM0456");
/// The routing layer of a direction of the signal wires has no resistance.
pub const SEGMENT_LAYER_NO_R: Code = Code::error("TIM0457");
/// The routing layers in use give the signal wires no layer of a direction.
pub const SEGMENT_NO_LAYER: Code = Code::error("TIM0458");
/// The library has no cut layer between two routing layers of a via stack of the signal wires.
pub const NO_CUT_LAYER: Code = Code::warning("TIM0459");
/// `timing.wire = table` and the command that builds the timer gives it no source of the tables.
pub const TABLE_NO_SOURCE: Code = Code::error("TIM0460");
/// A wire knob gives a value and the library has a model of its wires.
pub const WIRE_RC_AND_MODEL: Code = Code::error("TIM0461");
/// The model of the wires lacks a number for the capacitance of the via stacks of signal wires.
pub const NO_STACK_C: Code = Code::warning("TIM0462");
/// The nets of the clock network take a rate per um of the signal wires.
pub const WIRE_CLOCK_AS_SIGNAL: Code = Code::note("TIM0463");

/// The design has no top module.
pub const NO_TOP: Code = Code::error("TIM0102");
/// A combinational loop was broken at one arc.
pub const LOOP_BROKEN: Code = Code::warning("TIM0103");
/// A net has more than one driver.
pub const MULTI_DRIVER: Code = Code::error("TIM0104");
/// Nets with sinks have no driver.
pub const FLOATING_NET: Code = Code::note("TIM0105");
/// A pin of an instance is not a signal pin of its cell.
pub const PIN_NOT_IN_CELL: Code = Code::error("TIM0106");
/// A name lookup used up its step budget.
pub const LOOKUP_BUDGET: Code = Code::error("TIM0107");
/// The design has library cell instances and no library set.
pub const NO_LIBRARY: Code = Code::error("TIM0108");
/// A cell arc has a model that gives no delay without a library.
pub const ARC_MODEL_BAD: Code = Code::error("TIM0109");
/// Asynchronous preset and clear arcs are left out of the graph.
pub const PRESET_CLEAR_OFF: Code = Code::note("TIM0110");
/// Constants were propagated through the logic and their arcs disabled.
pub const CONSTANTS_PROPAGATED: Code = Code::note("TIM0111");
/// A case analysis value meets another constant on the same pin.
pub const CASE_CONFLICT: Code = Code::warning("TIM0112");
/// A case analysis value on a pin that has no net.
pub const CASE_UNCONNECTED: Code = Code::note("TIM0113");
/// Bidirectional pins are timed as a driver and a receiver apart.
pub const BIDIRECT_SPLIT: Code = Code::note("TIM0114");

/// A constraint query or name resolves to nothing.
pub const QUERY_EMPTY: Code = Code::error("TIM0201");
/// A pin pattern names a pin of a scope that synthesis dissolved and did not keep.
pub const PIN_NOT_KEPT: Code = Code::error("TIM0241");
/// A kept hierarchy pin is driven by a constant, so the constraint on it is dropped.
pub const PIN_CONSTANT: Code = Code::warning("TIM0242");
/// A pin pattern names a pin of a dissolved scope in a constraint file stored after `lower`.
pub const PIN_LATE: Code = Code::error("TIM0243");
/// A pin of a flattened scope lists a sink that a pass removed or that is no longer reached from
/// the net of the pin.
pub const PIN_STALE: Code = Code::error("TIM0245");
/// Objects declared missing by the flow take all objects of a list of a command that has no
/// effect on timing, and the command is dropped.
pub const DECLARED_MISSING_DROPPED_NO_TIMING: Code = Code::warning("TIM0244");
/// A query uses `-regexp` or `-nocase`.
pub const QUERY_FLAG: Code = Code::error("TIM0202");
// `TIM0203` (a constraint form the timer does not resolve yet) is retired and never reused:
// every form the SDC reader passes on is resolved.
/// A bare name matches objects of two kinds that the command accepts.
pub const NAME_AMBIGUOUS: Code = Code::error("TIM0204");
/// A driving cell, or a pin of it, is not in the library.
pub const DRIVING_CELL_UNKNOWN: Code = Code::error("TIM0205");
/// A file without `set_units` takes the units of the libraries.
pub const UNITS_FROM_LIBRARY: Code = Code::note("TIM0207");
/// A driving cell has no input transition.
pub const DRIVE_NO_SLEW: Code = Code::note("TIM0208");
/// Input ports have neither a driving cell nor an input transition.
pub const PORT_NO_SLEW: Code = Code::note("TIM0209");
/// Output ports have no load.
pub const PORT_NO_LOAD: Code = Code::note("TIM0210");
/// A load on a net, or a wire load on a port.
pub const LOAD_NOT_PIN: Code = Code::error("TIM0211");
/// The units of a file cannot be known.
pub const UNITS_UNKNOWN: Code = Code::error("TIM0212");
/// A `set_units` names a unit the timer does not know.
pub const UNIT_NAME: Code = Code::error("TIM0213");
/// A clock is defined twice.
pub const CLOCK_TWICE: Code = Code::error("TIM0214");
/// A clock has no waveform.
pub const CLOCK_NO_WAVEFORM: Code = Code::note("TIM0215");
/// A query returns objects of a kind the command does not accept.
pub const WRONG_KIND: Code = Code::error("TIM0216");
/// The source cannot answer a kind of query.
pub const KIND_UNSUPPORTED: Code = Code::error("TIM0217");
/// A driving cell does not determine its output pin or input pin.
pub const DRIVING_PIN_UNCLEAR: Code = Code::error("TIM0218");
/// The options of a command contradict each other.
pub const OPTIONS_CONTRADICT: Code = Code::error("TIM0219");
/// A port has a direction the command does not fit.
pub const PORT_DIRECTION: Code = Code::error("TIM0220");
/// A query needs the library set and none was given.
pub const LIBS_REQUIRED: Code = Code::error("TIM0221");
/// A register cell has no library cell.
pub const REGISTER_NO_LIB_CELL: Code = Code::error("TIM0222");
/// A second `set_units` in one file names another unit.
pub const UNITS_CONFLICT: Code = Code::error("TIM0223");
/// An I/O delay has a `-reference_pin` and a clock with no source.
pub const REF_PIN_VIRTUAL: Code = Code::error("TIM0224");
/// An I/O delay has a `-reference_pin` that names no single pin or port.
pub const REF_PIN_COUNT: Code = Code::error("TIM0225");
/// The `-reference_pin` of an I/O delay is not reached by its clock.
pub const REF_PIN_OFF_CLOCK: Code = Code::warning("TIM0226");
/// A `set_sense` form that the reader stores and the timer does not resolve.
pub const CONSTRAINT_UNRESOLVED: Code = Code::error("TIM0227");
/// An object the constraints name is missing from the netlist, and the flow declares it
/// cannot exist.
pub const QUERY_DECLARED_MISSING: Code = Code::note("TIM0228");
/// The library pin of a `load_of` is not in the libraries.
pub const LIB_PIN_UNKNOWN: Code = Code::error("TIM0229");
/// `set_disable_clock_gating_check` names objects, and the timer makes no gating checks.
pub const GATING_CHECK_NONE: Code = Code::note("TIM0230");
/// A bare name with wildcards in an object list is read as a pattern.
pub const NAME_READ_AS_PATTERN: Code = Code::note("TIM0231");
/// Objects declared missing by the flow take a command away that must not be dropped.
pub const DECLARED_MISSING_DROPS: Code = Code::error("TIM0232");
/// Objects declared missing by the flow take some sources of a clock away.
pub const DECLARED_MISSING_SOURCES: Code = Code::warning("TIM0233");
/// A query needs the connectivity of the netlist, which the resolution has not got.
pub const CONNECTIVITY_REQUIRED: Code = Code::error("TIM0234");
/// A library pin (`load_of`) is the value of a command other than `set_load`.
pub const LOAD_OF_OUTSIDE_LOAD: Code = Code::error("TIM0235");
/// A `-filter` expression breaks the syntax of the filter.
pub const FILTER_SYNTAX: Code = Code::error("TIM0236");
/// A `-filter` expression reads an attribute the filter does not know or cannot give.
pub const FILTER_ATTRIBUTE: Code = Code::error("TIM0237");
/// A `-filter` expression nests deeper than the limit.
pub const FILTER_DEPTH: Code = Code::error("TIM0238");
/// Objects declared missing by the flow take points away from the lists of an exception.
pub const DECLARED_MISSING_POINTS: Code = Code::warning("TIM0239");
/// Objects declared missing by the flow take all objects of a list, and the command is dropped.
pub const DECLARED_MISSING_DROPPED: Code = Code::warning("TIM0240");
/// A `set_max_delay` names a `-from` pin that starts no path or a `-to` pin that ends none.
pub const MAX_DELAY_INTERNAL: Code = Code::error("TIM0251");
/// A `set_multicycle_path` has neither `-setup` nor `-hold` and applies to setup.
pub const MCP_DEFAULT_SETUP: Code = Code::note("TIM0252");
/// A false path or multicycle names a `-from` pin or cell that starts no path or a `-to` pin or
/// cell that ends none; it is left out.
pub const EXC_POINT_NOT_END: Code = Code::warning("TIM0253");
/// An object of an exception list has no pin in the timing graph; it is left out.
pub const EXC_OFF_GRAPH: Code = Code::warning("TIM0254");
/// A `-through` pin of an exception is on the ideal clock network, which carries no data.
pub const EXC_THROUGH_CLOCK: Code = Code::warning("TIM0255");
/// A `-from` of an exception names the port a clock is defined on.
pub const EXC_FROM_CLOCK_PORT: Code = Code::warning("TIM0256");
/// `-rise_to` or `-fall_to` of an exception names a clock.
pub const EXC_EDGE_CLOCK: Code = Code::error("TIM0257");
/// An exception has a different number of `-through` points and `-through` edges.
pub const EXC_THROUGH_EDGES: Code = Code::error("TIM0258");

/// Arcs with a delay table but no delay fit read their tables in gain mode.
pub const NO_FIT: Code = Code::note("TIM0302");
/// An arc kind that the timer does not time.
pub const ARC_KIND_NOT_TIMED: Code = Code::note("TIM0304");

// `TIM0310` to `TIM0313` (the capped load of high-fanout nets) are retired and never reused: the
// buffered-net model replaced the cap.

/// A delay table has no transition table for the same edge.
pub const TRANSITION_MISSING: Code = Code::error("TIM0305");
/// A table uses a variable that its table kind does not allow.
pub const TABLE_VAR_NOT_ALLOWED: Code = Code::error("TIM0306");
/// Gain mode chose its reference buffer by the smallest area.
pub const GAIN_BUFFER_CHOSEN: Code = Code::note("TIM0307");
/// Gain mode has no usable reference buffer.
pub const GAIN_BUFFER: Code = Code::error("TIM0308");

/// More than one candidate master clock reaches the source pins of a generated clock.
pub const GEN_MASTER_UNCLEAR: Code = Code::error("TIM0270");
/// No candidate master clock reaches the source pins of a generated clock.
pub const GEN_SOURCE_UNREACHED: Code = Code::error("TIM0271");
/// A `set_clock_groups` has a single group.
pub const GROUPS_SINGLE: Code = Code::error("TIM0272");
/// A `set_clock_groups` has `-allow_paths`.
pub const GROUPS_ALLOW_PATHS: Code = Code::error("TIM0273");
/// A clock reaches a pin that is not a clock pin and not a buffer, inverter or clock gate input.
pub const CLOCK_AT_DATA: Code = Code::warning("TIM0274");
/// Endpoints that only constant nets reach are not timed.
pub const TIED_ONLY: Code = Code::note("TIM0275");
/// A clock goes through a non-unate arc, so its polarity at the pins behind it is both edges.
pub const CLOCK_NON_UNATE: Code = Code::note("TIM0276");
/// A clock has a period or a waveform the timer cannot use.
pub const CLOCK_WAVEFORM_BAD: Code = Code::error("TIM0277");
/// A clock has more than one pulse per period.
pub const CLOCK_MULTI_PULSE: Code = Code::error("TIM0278");
/// The master of a generated clock reaches its source pin with both polarities.
pub const GEN_SOURCE_BOTH: Code = Code::error("TIM0279");
/// The edges of a generated clock cannot be held exactly.
pub const GEN_TOO_FINE: Code = Code::error("TIM0280");
/// The master of a generated clock reaches two of its source pins with opposite polarities.
pub const GEN_SOURCE_OPPOSITE: Code = Code::error("TIM0281");
/// The setup and hold relation of two clocks cannot be computed exactly.
pub const RELATION_TOO_FINE: Code = Code::error("TIM0282");
/// A command that defines a clock takes a register set chosen by a clock.
pub const CLOCK_FILTER_DEFINES: Code = Code::error("TIM0283");
/// A net of a `set_ideal_network` without `-no_propagate`: it is taken with the option.
pub const IDEAL_NET_PROPAGATE: Code = Code::warning("TIM0284");
/// A net of a `set_ideal_network` has no driver, so nothing is made ideal.
pub const IDEAL_NET_NO_DRIVER: Code = Code::warning("TIM0285");
/// A network latency of the constraints on a propagated clock or pin is ignored.
pub const NETWORK_LATENCY_VOID: Code = Code::note("TIM0286");
/// A source latency of the constraints on a generated clock whose master is propagated is
/// ignored.
pub const GEN_SOURCE_LATENCY_VOID: Code = Code::note("TIM0287");
/// A propagated clock is defined on a pin that is not a port: slew 0 there.
pub const PROPAGATED_PIN_SOURCE: Code = Code::note("TIM0288");
/// Latency annotations name a pin that is not in the design: they are left out.
pub const ANNOT_PIN_GONE: Code = Code::note("TIM0289");
/// Latency annotations name a clock that is not defined: they are left out.
pub const ANNOT_CLOCK_GONE: Code = Code::note("TIM0290");
/// Endpoints with no capture clock, or registers whose clock pin has no clock, are not timed.
pub const UNCONSTRAINED: Code = Code::note("TIM0501");
// `TIM0502` (latches timed without time borrowing) is retired and never reused: the timer
// borrows time at latches.
/// Endpoints are checked for one of setup and hold only.
pub const CHECK_KIND_MISSING: Code = Code::note("TIM0503");
/// An input delay is dropped because its driving cell has no table for the edge.
pub const INPUT_DELAY_DROPPED: Code = Code::warning("TIM0504");
/// Two clocks have a long common period, so their edges meet at a small spacing.
pub const COMMON_PERIOD_LONG: Code = Code::note("TIM0506");
/// Endpoints with a capture clock that no launch reaches have no slack.
pub const NO_LAUNCH: Code = Code::note("TIM0505");
/// The time borrowing of latches still changed after `timing.latch_iterations` rounds.
pub const LATCH_UNSETTLED: Code = Code::warning("TIM0507");
/// Latches on a loop of latches with no fixed point have their borrow clipped at the end of the
/// window.
pub const LATCH_LOOP_CLIPPED: Code = Code::warning("TIM0508");
/// Pins with a check of a kind the timer does not do are not checked.
pub const CHECK_NOT_DONE: Code = Code::note("TIM0509");
/// Endpoints that only paths between clocks of exclusive clock groups reach are not timed.
pub const GROUPS_ONLY: Code = Code::note("TIM0510");
/// Endpoints that only false paths reach are not timed.
pub const FALSE_ONLY: Code = Code::note("TIM0511");
/// The exception states of an update are more than `timing.exc_states` allows.
pub const EXC_STATES_OVER: Code = Code::error("TIM0512");
/// The number of exception states and tags of an update.
pub const EXC_STATES: Code = Code::note("TIM0513");
/// Pins gate a clock in a cell that is not a clock gate; their gating checks are not done.
pub const GATING_NOT_CHECKED: Code = Code::note("TIM0514");
/// An ideal network reaches pins of sequential cells and stops there.
pub const IDEAL_STOPS: Code = Code::note("TIM0515");
/// Hold is not timed on a timer with the buffered-net model.
pub const BUFFERED_HOLD_NOT_TIMED: Code = Code::warning("TIM0516");

/// An incremental update gave a value that a full recompute does not.
pub const INCR_MISMATCH: Code = Code::error("TIM0601");
/// A cached arc delay, arc model, net load or net wire model differs from one computed from
/// scratch.
pub const CACHE_MISMATCH: Code = Code::error("TIM0602");
/// A graph that topology edits patched differs from the graph a fresh build makes.
pub const GRAPH_MISMATCH: Code = Code::error("TIM0603");
/// A move names a datapath candidate, which the timer cannot evaluate without a datapath source.
pub const MOVE_NO_DATAPATH: Code = Code::error("TIM0604");
/// A resize to a cell that does not time like the cell of the instance, so a cone cannot show it.
pub const MOVE_SHAPE: Code = Code::error("TIM0605");
/// A move names an instance, net, pin or cell that the timer cannot use for it.
pub const MOVE_UNUSABLE: Code = Code::error("TIM0606");
/// A move changes the tags of a vertex, so a cone cannot show it.
pub const MOVE_TAGS: Code = Code::error("TIM0607");
/// A topology edit kept a table of the resolved constraints that a global resolution changes.
pub const RESOLUTION_KEPT: Code = Code::error("TIM0609");
/// `Timer::evaluate` at a placement other than the one of the timer's last build or sync.
pub const EVAL_PLACEMENT: Code = Code::error("TIM0610");
/// A move touches a net of the network of a propagated clock.
pub const MOVE_PROPAGATED_CLOCK: Code = Code::error("TIM0611");
/// A buffer move evaluated on a timer with the buffered-net model.
pub const BUFFERED_BUFFER_MOVE: Code = Code::error("TIM0612");
/// A table or note a timer derives from its resolved constraints differs from the one derived
/// again from the constraints resolved again.
pub const DERIVED_MISMATCH: Code = Code::error("TIM0613");
/// The clock times of an incrementally updated timer differ from those of a fresh build.
pub const CLOCK_MISMATCH: Code = Code::error("TIM0614");
/// A move touches a net of an ideal clock on the way to a pin where the clock is data.
pub const MOVE_CLOCK_AS_DATA: Code = Code::error("TIM0615");

/// A report directory or one of its files cannot be written.
pub const REPORT_DIR: Code = Code::error("TIM0701");
/// A pin named in a query is not in the timing graph.
pub const QUERY_NO_PIN: Code = Code::error("TIM0702");
/// A clock named in a query is not defined by the constraints.
pub const QUERY_NO_CLOCK: Code = Code::error("TIM0703");

/// A parameter of a report has a value that the report cannot use.
pub const REPORT_PARAM: Code = Code::error("TIM0704");
/// Paths end at pins whose required time is set by the logic behind them.
pub const NO_OWN_CHECK: Code = Code::note("TIM0705");
/// A path query found fewer paths than it was asked for.
pub const FEWER_PATHS: Code = Code::note("TIM0706");

/// The timed design has instances of abstract estimated cell views.
pub const ESTIMATED_TIMING: Code = Code::note("TIM0707");
/// Pins whose slew is above their transition limit.
pub const DRC_TRANSITION: Code = Code::warning("TIM0708");
/// Nets whose load is above the capacitance limit of their driver.
pub const DRC_CAPACITANCE: Code = Code::warning("TIM0709");
/// Nets whose fanout load is above the fanout limit of their driver.
pub const DRC_FANOUT: Code = Code::warning("TIM0710");
/// Driver pins with no fanout limit.
pub const DRC_NO_FANOUT_LIMIT: Code = Code::note("TIM0711");
/// Nets of ideal networks are not checked.
pub const DRC_IDEAL_SKIPPED: Code = Code::note("TIM0712");
/// Constant nets are not checked.
pub const DRC_CONSTANT_SKIPPED: Code = Code::note("TIM0713");
/// Nets of the ideal clock network are not checked.
pub const DRC_CLOCK_SKIPPED: Code = Code::note("TIM0714");
/// Sink terminals without a fanout load count 1.
pub const DRC_ASSUMED_FANOUT_LOAD: Code = Code::note("TIM0715");
/// Pins with a transition limit and no slew are not checked.
pub const DRC_NO_SLEW: Code = Code::note("TIM0716");
/// The design-rule check needs a timer without the buffered-net model.
pub const DRC_BUFFERED: Code = Code::error("TIM0721");
/// Pins checked for transition with a slew that a source no launch reaches gives.
pub const DRC_UNTIMED_SLEW: Code = Code::note("TIM0719");
/// The untimed slews of the design-rule check did not settle within their sweep limit.
pub const DRC_UNSETTLED: Code = Code::warning("TIM0720");

/// `timing.set_io_latency` overwrote the latency of a virtual clock.
pub const IO_LATENCY_VIRTUAL: Code = Code::note("TIM0722");
/// `timing.set_io_latency` replaced a latency the constraints gave a real clock at ports.
pub const IO_LATENCY_REAL: Code = Code::note("TIM0723");
/// `timing.set_io_latency` found no propagated clock at a register pin.
pub const IO_LATENCY_NONE: Code = Code::note("TIM0724");
/// A page of paths is larger than the page limit.
pub const QUERY_PAGE_LIMIT: Code = Code::error("TIM0725");
/// A path query would walk more paths than the walk limit to reach its first row.
pub const QUERY_WALK_LIMIT: Code = Code::error("TIM0726");
/// A path query would scan more paths than the scan limit to find the ones it filters for.
pub const QUERY_SCAN_LIMIT: Code = Code::error("TIM0727");
/// A list of pins in a query is above the limit.
pub const QUERY_PINS_LIMIT: Code = Code::error("TIM0728");
/// The clock of the pins asked for is ideal there.
pub const QUERY_IDEAL_CLOCK: Code = Code::note("TIM0729");

/// An instance is of a cell that a corner of a scenario lacks.
pub const CELL_NOT_IN_CORNER: Code = Code::error("TIM0801");
/// No scenario is declared and the modes of the constraints do not include `default`.
pub const IMPLICIT_SCENARIO_MODE: Code = Code::error("TIM0802");
/// The scenarios are in more than one mode.
pub const SCENARIO_MODES: Code = Code::error("TIM0803");
/// A cell has other pins or arcs in a corner than in the first corner.
pub const CORNER_LAYOUT: Code = Code::error("TIM0804");
/// A timing option does not work with more than one corner.
pub const CORNER_OPTION: Code = Code::error("TIM0805");
/// A move evaluated gives a cell that a corner of a scenario lacks.
pub const MOVE_CELL_NOT_IN_CORNER: Code = Code::error("TIM0806");
/// A corner named for the SDF file is not the corner of a scenario of the timer.
pub const SDF_CORNER_UNKNOWN: Code = Code::error("TIM0807");
/// Not every corner of the SDF file was named: the file has single values or empty places.
pub const SDF_CORNERS_DEFAULT: Code = Code::note("TIM0808");
/// An option of the SDF file has a value outside its list.
pub const SDF_OPTION: Code = Code::error("TIM0809");
/// The timer is of another mode than the one the SDF file is asked for.
pub const SDF_MODE: Code = Code::error("TIM0810");
/// Where the interconnect delays of the SDF file come from.
pub const SDF_NET_SOURCE: Code = Code::note("TIM0811");
/// A library arc has no form in the written subset of SDF.
pub const SDF_NO_FORM: Code = Code::warning("TIM0812");
/// The `when` condition of an arc cannot be written as an SDF condition.
pub const SDF_WHEN: Code = Code::warning("TIM0813");
/// An `sdf_cond`, `sdf_cond_start` or `sdf_cond_end` is not in the SDF condition grammar.
pub const SDF_COND_UNWRITABLE: Code = Code::warning("TIM0814");
/// A timing check has a condition that no start or end condition carries.
pub const SDF_CHECK_COND: Code = Code::warning("TIM0815");
/// The limits of a timing check cannot be written in SDF.
pub const SDF_LIMIT: Code = Code::warning("TIM0816");
/// Delays, checks or interconnects the timer has no value for are left out of the SDF file.
pub const SDF_UNTIMED: Code = Code::note("TIM0817");
/// The pulse width or period data of a pin differs between the corners of the SDF file.
pub const SDF_CORNER_DIFFERS: Code = Code::warning("TIM0818");
/// An interconnect of the timer has the same pin at both ends.
pub const SDF_SELF_NET: Code = Code::warning("TIM0819");
/// A clock-to-output arc has no `sdf_edges`, and the SDF file keeps its clock edge.
pub const SDF_EDGES_DEFAULT: Code = Code::note("TIM0821");
/// Two clock-to-output arcs of one pin pair are written without an edge, so one delay is lost.
pub const SDF_EDGES_CLASH: Code = Code::warning("TIM0822");
/// An `sdf_edges` asks for a start edge on an arc that has no clock edge.
pub const SDF_EDGE_UNUSED: Code = Code::warning("TIM0823");
/// A net of a boundary query that the timed netlist lacks.
pub const NET_NOT_TIMED: Code = Code::error("TIM0824");
/// A pin of a block instance kept as a cell is not a port of the block.
pub const BLOCK_PIN_NOT_PORT: Code = Code::error("TIM0825");
/// A block kept as a cell has more port bits than the timer numbers.
pub const BLOCK_PORT_BITS: Code = Code::error("TIM0826");
/// Block input pins with no load on their net.
pub const BLOCK_PORT_NO_LOAD: Code = Code::note("TIM0827");
/// Block ports with no context in the exchange of boundary times.
pub const BOUNDARY_NO_CONTEXT: Code = Code::note("TIM0828");
/// Boundary seeds given to a timer with a propagated clock.
pub const BOUNDARY_PROPAGATED: Code = Code::error("TIM0829");
/// The clock tables of the two sides of a boundary exchange differ.
pub const BOUNDARY_CLOCKS: Code = Code::error("TIM0830");
/// Boundary seeds given to a timer whose wire model cannot read them.
pub const BOUNDARY_LUMPED: Code = Code::error("TIM0832");
/// A timing exception reaches a tag that crosses a block boundary.
pub const BOUNDARY_EXC_TAGS: Code = Code::error("TIM0833");
/// The exchange of block port times still changed after its last round.
pub const BOUNDARY_OPEN: Code = Code::error("TIM0835");
/// A clock reaches a port of a block inverted.
pub const BLOCK_CLOCK_INVERTED: Code = Code::error("TIM0836");
/// A clock is defined on a pin of a block.
pub const BLOCK_CLOCK_INSIDE: Code = Code::error("TIM0837");
/// A command names a pin or a cell of a block.
pub const BLOCK_NAMES_INSIDE: Code = Code::error("TIM0838");
/// A port of a block is reached by two clocks.
pub const BLOCK_PORT_CLOCKS: Code = Code::error("TIM0839");
/// A latency or an uncertainty is set on a pin of a block.
pub const BLOCK_PIN_CLOCK_CMD: Code = Code::error("TIM0840");
/// A generated clock of the top has a period or an edge that is no whole number of femtoseconds.
pub const BLOCK_CLOCK_INEXACT: Code = Code::error("TIM0841");
/// A clock reaches a port of a block through logic that the top reads as data.
pub const BLOCK_CLOCK_AS_DATA: Code = Code::error("TIM0843");
/// Finding the commands that name a pin of a block ran out of its steps.
pub const BLOCK_NAME_SCAN: Code = Code::error("TIM0844");
/// Port bits of a block that are constant in some instance are timed as free inputs.
pub const BLOCK_CONSTANT_FREE: Code = Code::note("TIM0845");
/// A step is given a knob that its timing model fixes.
pub const STEP_MODEL_FIXES: Code = Code::note("APP1439");
/// The design has no scenario in the mode a timer is asked for.
pub const SCENARIO_NO_MODE: Code = Code::error("TIM0820");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: STEP_ONE_SCENARIO,
        summary: "a step uses one scenario of a design that has more",
        explanation: "The design has more than one scenario, and the step works on the first one only: it reads its timing from the first scenario (its corner and its mode). The message names the step and the scenario. The result is right for that scenario and is not checked against the others. Run `timing.slack` or `timing.summary` for the others. Severity: note.",
    },
    CodeInfo {
        code: BUILD_COUNT_OVERFLOW,
        summary: "build census count overflow",
        explanation: "An input count or a conservative element bound does not fit its address \
                      range. The message names the count. This census counts elements, not \
                      allocated bytes. Severity: error.",
    },
    CodeInfo {
        code: INVARIANT,
        summary: "internal timer invariant broken",
        explanation: "The timer found a state that its own rules rule out, such as an index \
                      outside its table. This is a bug in the timer, not in the design. Report \
                      it with the message. Severity: error.",
    },
    CodeInfo {
        code: NO_TOP,
        summary: "design has no top module",
        explanation: "The timer starts from the top module of the design and the design has \
                      none. Set the top module, for example by reading a netlist with a top \
                      module. Severity: error.",
    },
    CodeInfo {
        code: LOOP_BROKEN,
        summary: "combinational loop broken",
        explanation: "A set of pins feeds itself through combinational arcs, so it has no \
                      level order. The timer disables the arc with the lowest source pin ID \
                      (and the lowest arc ID among its arcs) in the loop, so that the rest is \
                      timed. The message lists the pins of the loop in order and the arc that \
                      was disabled. Paths through the disabled arc are not timed. \
                      Severity: warning.",
    },
    CodeInfo {
        code: MULTI_DRIVER,
        summary: "net with more than one driver",
        explanation: "Two pins that drive a net whatever else is on it, a cell output or an \
                      input port, are on the same net. The timer has no model for contention or \
                      for a three-state bus. A bidirectional pin or port drives its \
                      net only when no such pin does, so it does not raise this error. The \
                      message names the net and the first two drivers. Remove or merge the \
                      drivers. Severity: error.",
    },
    CodeInfo {
        code: FLOATING_NET,
        summary: "nets with sinks and no driver",
        explanation: "Some nets have input pins or output ports but no driver. Their sinks are \
                      unconstrained startpoints: they have no arrival time and no check reads \
                      them. The message gives the count and names the first nets. \
                      Severity: note.",
    },
    CodeInfo {
        code: PIN_NOT_IN_CELL,
        summary: "pin is not a signal pin of its cell",
        explanation: "An instance has a pin whose name is not a pin of its library cell, or \
                      is an internal pin of it. The timer cannot place such a pin in the \
                      timing graph. The message names the pin and the cell. Correct the \
                      netlist. Severity: error.",
    },
    CodeInfo {
        code: LOOKUP_BUDGET,
        summary: "name lookup ran out of steps",
        explanation: "Matching a wildcard pattern against the names of the design took more \
                      matching steps than the budget of the lookup allows. The message names \
                      the pattern. Use a pattern that is more specific, or raise the budget. \
                      Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "design has cells and no library set",
        explanation: "The design has instances of library cells, but no library set is loaded, \
                      so the timer has no timing data for them. Load the library set the \
                      netlist was read with. Severity: error.",
    },
    CodeInfo {
        code: QUERY_EMPTY,
        summary: "constraint query resolves to nothing",
        explanation: "An object query (`get_ports`, `get_pins`, `get_cells`, `get_nets`, \
                      `get_clocks`, `all_inputs`, `all_outputs`, `all_registers`) or a bare \
                      name in a constraint file matches no object of the kind the command \
                      takes. The timer never reads an empty set as a silent no-op. The \
                      message names the pattern; the location is the query in the file. \
                      Correct the name or the pattern. Severity: error.",
    },
    CodeInfo {
        code: PIN_NOT_KEPT,
        summary: "pin of a dissolved scope was not kept",
        explanation: "A pin pattern of a constraint (`get_pins u1/clk_o`) names a pin of an \
                      instance whose scope the synthesis dissolved, and no buffer holds that \
                      pin: the hierarchy of the design was taken apart before the netlist was \
                      made, and the border of the scope, with the pins on it, is gone. The \
                      record of the hierarchy says that the scope was dissolved, so a pin of it \
                      cannot be found; the timer does not check that the module had a port of \
                      that name. The synthesis keeps no buffer for an `inout` port bit \
                      (`SYN1014`) nor for a query whose shape cannot name a pin of a dissolved \
                      scope (`SYN1017`), and a buffer that an edit took out is gone. `TIM0243` \
                      is the case of a constraint file stored after `lower`, `TIM0201` is for \
                      a name that matches nothing at all. The message names the pattern and \
                      the scope. Constrain a pin of a cell inside the scope, or the net, \
                      instead. Severity: error.",
    },
    CodeInfo {
        code: PIN_LATE,
        summary: "pin of a dissolved scope named by a constraint stored after lower",
        explanation: "A pin pattern of a constraint (`get_pins u1/clk_o`) names a pin of an \
                      instance whose scope the synthesis dissolved, and the constraint file \
                      was stored after the stage `lower` ran. The stage keeps a port bit of a \
                      dissolved scope as a buffer only when a constraint that is stored by \
                      then names it, so a file that comes later has no pin to find. The record \
                      of the hierarchy holds the number of constraint files the stage saw; a \
                      file with a larger index is late. The message names the pattern, the \
                      scope and the file. Read the constraint file (`io.read_sdc`) before the \
                      stage `lower` and run the synthesis again, or constrain a pin of a cell \
                      inside the scope, or the net, instead. Severity: error.",
    },
    CodeInfo {
        code: PIN_STALE,
        summary: "hierarchy pin of a flattened scope lists a sink that is gone",
        explanation: "A constraint names a pin of a scope that `design.flatten` removed, and \
                      the record of the hierarchy lists the sinks that were behind that pin. \
                      One of them is no longer in the netlist and no sink took its place \
                      (a removed buffer is replaced by the sinks that moved to the net of its \
                      input), or is no longer reached from the net of the pin by a chain of \
                      buffers and inverters, because a pass merged it or put logic in front \
                      of it. The far side of the \
                      pin is then not known, and the timer does not read it off the net, \
                      which can hold sinks that were never behind the pin. The message names \
                      the pin and the sink. Constrain a pin of a cell inside the scope, or the \
                      net, instead, or apply the constraint before the pass that changed the \
                      netlist. Severity: error.",
    },
    CodeInfo {
        code: PIN_CONSTANT,
        summary: "kept hierarchy pin is driven by a constant",
        explanation: "A constraint names a pin of a scope that the synthesis dissolved and kept \
                      as a buffer, and a constant (a tied net or a tie cell) drives that \
                      buffer. A constant has no edge and no path, so a clock, a delay or an \
                      exception on the pin has nothing to apply to: the timer leaves the pin \
                      out of the list it is in, and a command whose lists lose every object is \
                      not applied. The message names the pin. Constrain a pin that a signal \
                      drives, or remove the constraint. Severity: warning.",
    },
    CodeInfo {
        code: QUERY_FLAG,
        summary: "query with -regexp or -nocase",
        explanation: "A query uses `-regexp` or `-nocase`. The timer matches the wildcards `*` \
                      and `?` only, in the case of the name. Write the names with wildcards. \
                      Severity: error.",
    },
    CodeInfo {
        code: NAME_AMBIGUOUS,
        summary: "bare name matches two kinds of object",
        explanation: "A bare name in an object list matches objects of two kinds that the \
                      command accepts at the same priority, such as a port and a clock. The \
                      timer does not pick one. The message names both kinds. Use \
                      `get_ports` or `get_clocks` to say which is meant. Severity: error.",
    },
    CodeInfo {
        code: DRIVING_CELL_UNKNOWN,
        summary: "driving cell or pin not in the library",
        explanation: "`set_driving_cell` names a library cell, a library, a pin or an arc that \
                      the loaded libraries do not have. The message names what is missing. \
                      Correct the name or load the library. Severity: error.",
    },
    CodeInfo {
        code: UNITS_FROM_LIBRARY,
        summary: "constraint file without units takes the library units",
        explanation: "A constraint file has values in time or capacitance and no `set_units` \
                      for it. SDC 2.2 publishes no default, so the timer takes the units of \
                      the Liberty source recorded in the libraries. The message names the \
                      file, the quantity and the unit. Add `set_units` to the file to state \
                      the units. Severity: note.",
    },
    CodeInfo {
        code: DRIVE_NO_SLEW,
        summary: "driving cell without input transition",
        explanation: "`set_driving_cell` has no `-input_transition_rise` or \
                      `-input_transition_fall` for an input edge, so the slew at the input of \
                      the driving cell is 0. The message names the command location and the \
                      edges. Add the input transition to state the slew. Severity: note.",
    },
    CodeInfo {
        code: PORT_NO_SLEW,
        summary: "input ports without driving cell or input transition",
        explanation: "Some input ports have neither `set_driving_cell` nor \
                      `set_input_transition` for an edge and analysis kind, so their slew is \
                      0. The message gives the count and names the first ports. Constrain \
                      the ports to state the slew. Severity: note.",
    },
    CodeInfo {
        code: PORT_NO_LOAD,
        summary: "output ports without load",
        explanation: "Some output ports have no `set_load` for the minimum or the maximum, so \
                      that load is 0. The message gives the count and names the first ports. \
                      Constrain the ports to state the load. Severity: note.",
    },
    CodeInfo {
        code: LOAD_NOT_PIN,
        summary: "load on a net or a wire load on a port",
        explanation: "`set_load` is on a net, or on a port with `-wire_load`. The wire model \
                      owns the capacitance of wires, so the timer takes the load of a port \
                      only as a total or pin load. Set the load on the port without \
                      `-wire_load`. Severity: error.",
    },
    CodeInfo {
        code: UNITS_UNKNOWN,
        summary: "units of a constraint file cannot be known",
        explanation: "A constraint file has values in time or capacitance without \
                      `set_units`, and the libraries cannot give the unit: none of them \
                      records the units of its Liberty source, or two of them record \
                      different ones. The message names the libraries. Add `set_units` to \
                      the file. Severity: error.",
    },
    CodeInfo {
        code: UNIT_NAME,
        summary: "unit name not known",
        explanation: "`set_units` gives a time or capacitance unit that the timer does not \
                      know. Time units are s, ms, us, ns, ps and fs; capacitance units are F, \
                      mF, uF, nF, pF and fF. The message names the unit. Severity: error.",
    },
    CodeInfo {
        code: CLOCK_TWICE,
        summary: "clock defined twice",
        explanation: "A `create_clock` or `create_generated_clock` reuses the name of an \
                      earlier clock, or puts a clock on pins or ports that already have one \
                      without `-add`. The timer does not replace clocks. The message names the clock and the earlier definition. Give the \
                      clock a new name and `-add`, or remove the earlier command. \
                      Severity: error.",
    },
    CodeInfo {
        code: CLOCK_NO_WAVEFORM,
        summary: "clock without waveform",
        explanation: "`create_clock` has no `-waveform`. The clock rises at 0 and falls at half \
                      its period (50 percent duty cycle). SDC 2.2 gives only the syntax \
                      `[-waveform edge_list]` (p17) and no default; this default is the \
                      timer's own. The message names the clock. Add `-waveform` to state the \
                      edges. Severity: note.",
    },
    CodeInfo {
        code: WRONG_KIND,
        summary: "query returns objects the command does not accept",
        explanation: "An object query returns objects of a kind that the command does not \
                      take, such as `get_cells` as the port of `set_input_delay`. The \
                      message names the command argument and the kind. Use the query for the \
                      kind the command takes. Severity: error.",
    },
    CodeInfo {
        code: KIND_UNSUPPORTED,
        summary: "source cannot answer this kind of query",
        explanation: "The timing source names no objects of the kind that the query asks for, \
                      so it cannot be resolved. A source for the Bit IR names ports and \
                      registers only. The message names the kind. Severity: error.",
    },
    CodeInfo {
        code: DRIVING_PIN_UNCLEAR,
        summary: "driving cell pin not determined",
        explanation: "`set_driving_cell` gives no `-pin` and the cell does not have exactly \
                      one output, or gives no `-from_pin` and more than one input pin has an \
                      arc to the output. The timer does not pick one. The message names the \
                      cell and the candidates. Add `-pin` or `-from_pin`. Severity: error.",
    },
    CodeInfo {
        code: OPTIONS_CONTRADICT,
        summary: "options of a command contradict each other",
        explanation: "A command selects early and late with two options that have no value in \
                      common, such as `-min` with `-late`. The message names the command. \
                      Remove one option. Severity: error.",
    },
    CodeInfo {
        code: PORT_DIRECTION,
        summary: "port direction does not fit the command",
        explanation: "A port is the object of a command that needs another direction: an input \
                      delay or a driving cell on an output port, or an output delay or a load \
                      on an input port. The message names the port and the command. \
                      Severity: error.",
    },
    CodeInfo {
        code: LIBS_REQUIRED,
        summary: "query needs the library set",
        explanation: "An `all_registers` query that asks for pins reads the `Sequential` \
                      record of the library cells, and no library set was given to the \
                      resolution. The message names the query. Load the library set the design \
                      was read with. Severity: error.",
    },
    CodeInfo {
        code: REGISTER_NO_LIB_CELL,
        summary: "register cell without library cell",
        explanation: "An `all_registers` query asks for the pins of a register, and the timing \
                      source has no library cell for it, so its pins cannot be read from the \
                      library. The message names the cell. Severity: error.",
    },
    CodeInfo {
        code: UNITS_CONFLICT,
        summary: "set_units conflicts with an earlier one in the file",
        explanation: "A constraint file declares the time or capacitance unit twice with \
                      different units. Values before the second command would change meaning, \
                      so the timer does not guess. The message names the file and both units. \
                      Declare the units once, at the top of the file. Severity: error.",
    },
    CodeInfo {
        code: REF_PIN_VIRTUAL,
        summary: "reference pin with a clock that has no source",
        explanation: "`set_input_delay` or `set_output_delay` has `-reference_pin` and a clock \
                      defined without source objects (a virtual clock). Such a clock has no \
                      network, so it has no arrival at a pin. Name a clock that reaches the \
                      pin, or leave out `-reference_pin`. Severity: error.",
    },
    CodeInfo {
        code: REF_PIN_COUNT,
        summary: "reference pin names no single object",
        explanation: "The `-reference_pin` of `set_input_delay` or `set_output_delay` matches \
                      no port or pin, or more than one. The delay is relative to the clock \
                      arrival at one pin. The message names the count. Name one pin or port. \
                      Severity: error.",
    },
    CodeInfo {
        code: REF_PIN_OFF_CLOCK,
        summary: "reference pin not reached by the clock",
        explanation: "The `-reference_pin` of `set_input_delay` or `set_output_delay` is not \
                      on the clock network of the clock of the delay, so the clock has no \
                      arrival there. The delay is taken relative to the ideal arrival: the source \
                      latency of the clock, and for an output delay also the latency the \
                      constraints give the pin or the clock. The message names the pin and \
                      the clock, once for each pair. Name a pin the \
                      clock reaches. Severity: warning.",
    },
    CodeInfo {
        code: CONSTRAINT_UNRESOLVED,
        summary: "set_sense form the timer does not resolve",
        explanation: "`set_sense` has a form that the reader stores and the timer cannot \
                      apply: `-type data` or `-clock_leaf`. Skipping it would leave paths \
                      timed that the file changes, so the timer refuses it. The message \
                      names the form. Remove the form from the constraints. Severity: error.",
    },
    CodeInfo {
        code: CONNECTIVITY_REQUIRED,
        summary: "query needs the connectivity of the netlist",
        explanation: "A query reads the connectivity of the netlist (`-of_objects`, \
                      `-filter`, or a pin of a module instance that stands for the net behind \
                      it) and this resolution has not got it, so the objects cannot be \
                      found. The message names the query. Resolve the constraints against a \
                      netlist. Severity: error.",
    },
    CodeInfo {
        code: LOAD_OF_OUTSIDE_LOAD,
        summary: "library pin used outside set_load",
        explanation: "A library pin (`load_of`) is a value of `set_load` only, and another \
                      command takes it as an object. The message names the command. Remove \
                      it from that command. Severity: error.",
    },
    CodeInfo {
        code: FILTER_SYNTAX,
        summary: "filter expression breaks the syntax",
        explanation: "A `-filter` expression is empty, has an operator the filter does not \
                      have, a missing value, a quote or parenthesis that is not closed or \
                      text after the end of the expression. The message names the filter and \
                      the problem. Write the expression as the filter reads it (`==`, `!=`, \
                      `=~`, `&&`, `||`, `!`, parentheses). Severity: error.",
    },
    CodeInfo {
        code: FILTER_ATTRIBUTE,
        summary: "filter attribute not read",
        explanation: "A `-filter` expression names an attribute the filter does not read, \
                      uses an attribute as a flag that is not one, or reads an attribute of \
                      pins on another kind of object. The message names the filter and the \
                      attribute. Use `pin_direction`, `is_sequential`, `full_name` or \
                      `name` on objects that have them. Severity: error.",
    },
    CodeInfo {
        code: FILTER_DEPTH,
        summary: "filter expression nests too deep",
        explanation: "A `-filter` expression has parentheses or `!` nested deeper than the \
                      limit of the filter reader, which bounds the work on file content. The \
                      message names the limit. Write a flatter expression. Severity: error.",
    },
    CodeInfo {
        code: QUERY_DECLARED_MISSING,
        summary: "object missing from the netlist as declared by the flow",
        explanation: "A name or pattern of the constraints matches no object, and a row of \
                      the flow (`sdc_unresolved`) declares that such objects cannot exist in \
                      this netlist, for example a pin inside a pad macro that the pad cell of \
                      the kit does not have. The object is left out of the command; a command \
                      that has no object left is not applied. The message names the object, \
                      the row and its reason. A command whose objects are all missing is dropped only \
                      where dropping makes the timing more pessimistic (a false path, a \
                      multicycle path for `-hold` alone, `set_case_analysis`, `set_sense`, \
                      the clock gating check disable, `set_clock_groups`) or changes no \
                      timing at all (`set_dont_touch`, `TIM0244`); any other is \
                      `TIM0232`. An object that no row covers is `TIM0201`. \
                      Severity: note.",
    },
    CodeInfo {
        code: DECLARED_MISSING_DROPS,
        summary: "declared-missing objects drop a command that must stay",
        explanation: "Every object of a list of a command is missing from the netlist and a \
                      row of the flow (`sdc_unresolved`) declares it missing, and the command \
                      is one that makes the timing less pessimistic when it is dropped or that \
                      cannot be dropped at all: a clock definition, a delay, a latency, an \
                      uncertainty, a load, a drive, a maximum delay, a setup multicycle \
                      path, `set_ideal_network`. The timing would differ from what the file \
                      constrains. The message names the command, the object and the row. \
                      Remove the command from the file list with `sdc_skip`, or make the \
                      object exist. Severity: error.",
    },
    CodeInfo {
        code: DECLARED_MISSING_POINTS,
        summary: "declared-missing objects take objects away from a command",
        explanation: "A command that is not a clock definition names several objects in a \
                      list (an exception in its `-from`, `-through` or `-to`), and some of \
                      them are missing from the netlist as a row of the flow \
                      (`sdc_unresolved`) declares, while every list keeps an object. The \
                      command applies to the others only: an exception covers fewer paths, a \
                      delay or a load fewer ports. The message names the objects and the \
                      rows. Make the objects exist or correct the rows. Severity: warning.",
    },
    CodeInfo {
        code: DECLARED_MISSING_DROPPED,
        summary: "declared-missing objects drop a command that only adds pessimism",
        explanation: "Every object of a list of a command is missing from the netlist as a \
                      row of the flow (`sdc_unresolved`) declares, and the command is one \
                      whose absence only makes the timing more pessimistic (a false path, a \
                      multicycle path for `-hold` alone, `set_case_analysis`, `set_sense`, a \
                      clock gating check disable, `set_clock_groups`). The whole command is \
                      not applied, never the list alone, which would widen it. The message \
                      names the list, the objects and the rows. Severity: warning.",
    },
    CodeInfo {
        code: DECLARED_MISSING_DROPPED_NO_TIMING,
        summary: "declared-missing objects drop a command that has no effect on timing",
        explanation: "Every object of a list of a command is missing from the netlist as a \
                      row of the flow (`sdc_unresolved`) declares, and the command is one \
                      that changes no timing result whether it is applied or not: \
                      `set_dont_touch` only marks cells and nets for the optimisation, and an \
                      object that does not exist cannot be changed by it. The whole command \
                      is not applied. The message names the list, the objects and the rows. \
                      Severity: warning.",
    },
    CodeInfo {
        code: DECLARED_MISSING_SOURCES,
        summary: "declared-missing objects take sources away from a clock",
        explanation: "A clock definition names several sources, and some of them are missing \
                      from the netlist as a row of the flow (`sdc_unresolved`) declares. The \
                      clock is defined at the others only, so the paths of the missing \
                      sources are not timed from it. The message names the command, the \
                      sources and the row. Make the sources exist or correct the row. \
                      Severity: warning.",
    },
    CodeInfo {
        code: LIB_PIN_UNKNOWN,
        summary: "library pin of load_of not found",
        explanation: "The `load_of` of a `set_load` names a library pin as \
                      `library/cell/pin`, and the libraries of the design have no such pin: the \
                      cell is not there, it is in another library, or it has no such pin. The \
                      message says which. Write a pin of a loaded library. Severity: error.",
    },
    CodeInfo {
        code: GATING_CHECK_NONE,
        summary: "clock gating checks are not made",
        explanation: "`set_disable_clock_gating_check` names cells or pins, and the timer \
                      makes no clock gating checks (`set_clock_gating_check` is refused for \
                      that reason), so there is no check to disable and the command changes \
                      nothing. The message says how many objects it names. The note keeps the \
                      command from being dropped without a trace. Severity: note.",
    },
    CodeInfo {
        code: NAME_READ_AS_PATTERN,
        summary: "name with wildcards read as a pattern",
        explanation: "A bare name of an object list (`-from SPI_D*`, a pin list) has `*` or \
                      `?`. SDC 2.2 gives such a name no pattern rule, and a bare name is \
                      otherwise read as it is written. The timer reads a name with wildcards \
                      as a pattern, as the constraint files that write it mean it: it names \
                      every port, pin, cell or net of the first kinds that match. The message \
                      names the text. Write the `get_*` query to remove the note. \
                      Severity: note.",
    },
    CodeInfo {
        code: MAX_DELAY_INTERNAL,
        summary: "set_max_delay on a pin that is no startpoint or endpoint",
        explanation: "A `set_max_delay` names, in `-from`, a pin that starts no path (an input \
                      port, or the clock pin or output of a register) or a cell with no such \
                      pin, or, in `-to`, a pin that ends none (an output port, or a data pin \
                      with a check) or a cell with no such pin. The pin would have to cut the \
                      paths through it into two (path segmentation), which the timer does not \
                      do; the message names the pin or cell and the issue that adds it. Name \
                      the startpoints and endpoints of the paths, or use `-through` for the \
                      pin. Severity: error.",
    },
    CodeInfo {
        code: MCP_DEFAULT_SETUP,
        summary: "set_multicycle_path without -setup or -hold applies to setup",
        explanation: "A `set_multicycle_path` has neither `-setup` nor `-hold`. The timer \
                      applies it to the setup check, and the hold check follows the moved \
                      setup edge. Write `-setup` to say so, or add a `-hold` multicycle to \
                      move the hold check back. Severity: note.",
    },
    CodeInfo {
        code: EXC_POINT_NOT_END,
        summary: "exception -from or -to names a pin that starts or ends no path",
        explanation: "A `set_false_path` or `set_multicycle_path` names, in `-from`, a pin \
                      that starts no path (an input port, or the clock pin or output of a \
                      register) or, in `-to`, a pin that ends none (an output port, or a data \
                      pin with a check), or a cell with no such pin. It is left out of the \
                      list, since the exception would match nothing there; a list left empty \
                      matches nothing, so the exception is dropped and no check changes. The \
                      message names the pin or cell. Use `-through` for a pin inside a path, \
                      and `-from` the clock for a pin where a clock starts as data. \
                      Severity: warning.",
    },
    CodeInfo {
        code: EXC_OFF_GRAPH,
        summary: "exception list names an object on no path",
        explanation: "A `-from`, `-through` or `-to` list of an exception names a pin that is \
                      not in the timing graph (it is not connected), or a cell or net with no \
                      pin in it. No path passes the object, so it is left out of the list; a \
                      list left empty matches nothing, so the exception is dropped and no \
                      check changes. The message names the object. Severity: warning.",
    },
    CodeInfo {
        code: EXC_THROUGH_CLOCK,
        summary: "exception -through names a pin of the ideal clock network",
        explanation: "A `-through` list of an exception names a pin of the ideal clock network \
                      (found after the clock network is traced). The network carries no data, \
                      so no path of the exception passes the pin. The message names the first \
                      such pin. Name a data pin, or `-from` the clock. Severity: warning.",
    },
    CodeInfo {
        code: EXC_FROM_CLOCK_PORT,
        summary: "exception -from names the port of a clock",
        explanation: "A `-from` list of an exception names an input port that a clock is \
                      defined on. The clock network is ideal and carries no data, so no path \
                      starts at the port and the exception never matches there. The message \
                      names the port and the clock; write `-from` the clock for the paths it \
                      launches. Severity: warning.",
    },
    CodeInfo {
        code: EXC_EDGE_CLOCK,
        summary: "-rise_to or -fall_to names a clock",
        explanation: "The `-rise_to` or `-fall_to` list of an exception names a clock. The \
                      edge could be that of the capture clock or that of the data at the \
                      endpoint, and no held source says which, so the timer does not guess. \
                      Name the endpoint pins with `-rise_to` or `-fall_to`, or the clock with \
                      `-to`. Severity: error.",
    },
    CodeInfo {
        code: EXC_THROUGH_EDGES,
        summary: "through points and through edges differ in number",
        explanation: "An exception has one edge selection (`-rise_through`, `-fall_through`) \
                      for each `-through` point, and the two lists have a different length, \
                      so a point would be left without an edge or an edge without a point. \
                      The message names the two numbers. The reader of the constraints and \
                      the checkpoint make the lists equal. Severity: error.",
    },
    CodeInfo {
        code: NO_FIT,
        summary: "arcs without a delay fit read their tables",
        explanation: "Some arcs have a delay table but no delay fit, for example an arc with a \
                      table for one output edge only, which the fit needs for both. In gain \
                      mode these arcs read their tables, with linear extrapolation and no \
                      clamping. The message gives the count and names the first arcs. \
                      Severity: note.",
    },
    CodeInfo {
        code: ARC_KIND_NOT_TIMED,
        summary: "arc kind not timed",
        explanation: "The library has arcs of a kind that the timer does not time: recovery and \
                      removal checks, minimum pulse width and non-sequential checks. The \
                      message gives the kind and the count. Severity: note.",
    },
    CodeInfo {
        code: TRANSITION_MISSING,
        summary: "delay table without transition table",
        explanation: "An arc has a delay table (cell_rise or cell_fall) but no transition table \
                      (rise_transition or fall_transition) for the same edge. The reference \
                      requires them together. The message names the cell, the arc and the \
                      tables. Add the transition table to the library. Severity: error.",
    },
    CodeInfo {
        code: TABLE_VAR_NOT_ALLOWED,
        summary: "table variable not allowed for the table kind",
        explanation: "A table axis has a variable that the reference does not allow for that \
                      kind of table: a delay or transition table takes the input transition and \
                      the output load, a constraint table the constrained and the related pin \
                      transition. The message names the cell, the arc, the table and the \
                      variable. Correct the template in the library. Severity: error.",
    },
    CodeInfo {
        code: BUFFERED_NETS,
        summary: "nets timed with the buffered-net model",
        explanation: "`timing.buffered` is on: the model selects the nets an optimal buffering \
                      would buffer, and the timer gives them the driver load and the delay and \
                      slew at each sink of the model, with no wire model of their own. The \
                      message gives the count and the ten nets with the most sinks, in net \
                      order. One note per build. Severity: note.",
    },
    CodeInfo {
        code: BUFFERED_NONE,
        summary: "no net is selected for the buffered-net model",
        explanation: "`timing.buffered` is on, but the model selects no net: for every net it is \
                      offered, the delay of an optimal buffering is not below the delay of the \
                      net as it is, and the net as it is breaks no limit of its driver. The \
                      timing then equals that of `timing.buffered off`. The message gives the \
                      number of nets offered (data nets with a driver and a sink, none in the \
                      clock network). One note per build, instead of `TIM0421`. Severity: note.",
    },
    CodeInfo {
        code: BUFFERED_HOLD_NOT_TIMED,
        summary: "hold is not timed with the buffered-net model",
        explanation: "With `timing.buffered` on the timer does not time hold at any endpoint: \
                      the model serves setup-driven decisions, and hold is fixed later on real \
                      trees. Every hold check leaves hold WNS and TNS and counts in \
                      `timing.not_timed.hold`. The message gives the number of endpoints with a \
                      hold check. One warning per update. Severity: warning.",
    },
    CodeInfo {
        code: BUFFERED_BUFFER_MOVE,
        summary: "a buffer move on a timer with the buffered-net model",
        explanation: "`Timer::evaluate` refuses a buffer move on a timer with the buffered-net \
                      model: the cone times the split nets with their trees, and the commit \
                      would select them, so the answer would not be that of the commit. Resizes \
                      are accepted. Build the timer with `timing.buffered = off` to evaluate a \
                      buffer. Severity: error.",
    },
    CodeInfo {
        code: GAIN_BUFFER_CHOSEN,
        summary: "gain mode chose its reference buffer",
        explanation: "The delay mode `gain` puts an ideal tree of a reference buffer on every \
                      net whose load exceeds `timing.gain_target` times the input capacitance of \
                      the largest cell of its driver's sizing family. It takes the buffer of the \
                      smallest area that is not marked dont_use, ties by name. The message names \
                      the cell. Severity: note.",
    },
    CodeInfo {
        code: GAIN_BUFFER,
        summary: "no reference buffer for gain mode",
        explanation: "The delay mode `gain` needs a reference buffer: a core cell with one \
                      signal input, one output whose function is that input and a \
                      positive-unate arc between them. The library set has no such cell that is \
                      not marked dont_use, or a caller named a cell that does not exist or is no \
                      buffer. Severity: error.",
    },
    CodeInfo {
        code: OVERLAY_STALE,
        summary: "placement view does not belong to the design",
        explanation: "A timer that reads pin locations from a placement view (a placement overlay, or the committed placement of a snapshot) needs a view made for the generation of the design it times (compaction renumbers instances). Places for instance slots beyond the design are allowed: an undo removes instances and IDs are not reused. The message gives both generations. Make the view again from the current snapshot. Severity: error.",
    },
    CodeInfo {
        code: WIRE_RC_AND_RANGE,
        summary: "wire RC value and layer range for one kind of net",
        explanation: "The estimate of one kind of net has both an explicit RC (`wire.signal_r_kohm_per_um` and `wire.signal_c_ff_per_um`, or the `wire.clock_` pair) and a layer range (`wire.signal_layer_range`, or `wire.clock_layer_range`). An explicit RC replaces the values of the layers, so the range would have no meaning. The message names the knobs. Unset one of them. Severity: error.",
    },
    CodeInfo {
        code: WIRE_BOUND,
        summary: "high-fanout nets with a strip bound of their wire instead of a Steiner tree",
        explanation: "The parasitics estimator was made with a terminal bound (the stage `buffer` makes its estimator with `timing.hfn.threshold`), and these nets have at least that many load terminals. Each one has no Steiner tree: its wire is the strip tree over the bounding box of its pins (lines along the direction that gives the shorter tree, a trunk at the driver and a stub from each sink across to the nearest line), whose length bounds that of a minimum rectilinear Steiner tree from above, priced at the larger unit RC of the two directions. The driver sees the wire and pin capacitance lumped, and every sink the Elmore bound of the longest path of that tree times the whole capacitance. The cost is linear in the pins. The message gives the count and names the first nets. Severity: note.",
    },
    CodeInfo {
        code: STORED_RC_UNUSABLE,
        summary: "stored RC network that does not reach every pin of its net",
        explanation: "The timer reads the RC network stored for a net in the RC corner of its corner before it estimates the wire. A network is used only when every node is reached from the driver through its resistors, its values are finite and not negative, and it has a node for every pin of the net (an instance pin by its pin ID, a port by the only node without a pin at its location). A loop of resistors is no reason to refuse a network (`TIM0455`). For these nets the network fails one of those rules, so each one is timed with the estimate of `timing.wire` as a net without a network (with `timing.wire = none`, that is no wire), never with a wrong network. The message gives the count and names the first nets. Re-extract the net or drop its network. Severity: note.",
    },
    CodeInfo {
        code: PARASITICS_USED,
        summary: "nets timed with stored parasitics and nets timed with the estimate",
        explanation: "The design has stored parasitics in the RC corner of the corner the timer times. The message gives the number of nets timed with their stored RC network, the nets timed with the estimate because they have no stored network, and the nets timed with the estimate because their network is unusable (TIM0423). Nets without a wire (ideal or constant nets) are not counted. It is given when the timer is built, whatever `timing.wire` says. Severity: note.",
    },
    CodeInfo {
        code: WAVE_NO_CCS,
        summary: "arcs and output edges without a CCS current waveform",
        explanation: "The library has no `output_current_rise` or `output_current_fall` vectors for these arcs and output edges (an arc and an edge with a delay table), so they have no current waveform of the library and are timed with a fitted driver (a current source fitted to the delay and slew tables) where the tables allow one, otherwise with the effective capacitance model. The message gives the count and names the first three, as cell, arc and output edge. It is given once when the timer is built with the waveform model. Severity: note.",
    },
    CodeInfo {
        code: WAVE_CCS_RAIL,
        summary: "CCS current vectors that do not reach the rail",
        explanation: "For these arcs and output edges at least one current vector, integrated over its time axis, makes less than 95 % of the swing (CCS timing characterization guide, sections 6.7 and 7), so the vectors are not used and the arc is timed with a fitted driver (a current source fitted to the delay and slew tables) where the tables allow one, otherwise with the effective capacitance model. The message gives the count and names the first three, as cell, arc and output edge. It is given once when the timer is built with the waveform model. Severity: note.",
    },
    CodeInfo {
        code: WAVE_CCS_REFERENCE,
        summary: "CCS reference times unequal across loads or negative",
        explanation: "For these arcs and output edges the `reference_time` of the vectors of one input slew differs between the loads, or is negative (CCS timing characterization guide, sections 2.6 and 2.7), so the vectors are not used and the arc is timed with a fitted driver (a current source fitted to the delay and slew tables) where the tables allow one, otherwise with the effective capacitance model. The message gives the count and names the first three, as cell, arc and output edge. It is given once when the timer is built with the waveform model. Severity: note.",
    },
    CodeInfo {
        code: WAVE_CCS_AXES,
        summary: "CCS vectors not on the axes of the delay tables",
        explanation: "For these arcs and output edges the vectors do not lie on the grid of the delay and transition tables (one vector for each input slew and load of the table, and the table is by input slew and load), so the vectors are not used and the arc is timed with a fitted driver (a current source fitted to the delay and slew tables) where the tables allow one, otherwise with the effective capacitance model. The message gives the count and names the first three, as cell, arc and output edge. It is given once when the timer is built with the waveform model. Severity: note.",
    },
    CodeInfo {
        code: WAVE_FIT_NO_SOLUTION,
        summary: "fitted driver with no solution at a grid point",
        explanation: "These arcs and output edges have no usable CCS current waveform, so the library build fitted an effective current source to the delay and slew tables at every grid point, and the fit has no solution at a grid point: the slope of the delay in the load is not positive or not finite (a load axis of one point has no slope), the slew or the capacitance of the source is not positive, the slope of the transition is not finite, the ratio of the transition slope to the delay slope is so large that no source resolves it in double precision, or the thresholds of the library are not `0 < lower slew < output < upper slew < 1`. A ratio below the limit of a current source is no failure: that point takes a constant current. The arc has no waveform at all, never half of its points, so correlate mode times it with the effective capacitance model of the tables. The message gives the count and names the first three, as cell, arc, output edge and the grid point (input slew and load). It is given once when the timer is built with the waveform model. Severity: note.",
    },
    CodeInfo {
        code: WAVE_NO_WAVE,
        summary: "driver arc with no waveform, timed with the effective capacitance model",
        explanation: "In correlate mode a driver is read through the current waveform of its arc. For these nets an arc of the driver has no waveform for the output edge (the library has no CCS current vectors for it, or they were not usable, see `TIM0425` to `TIM0428`), so the driver is timed with the effective capacitance model of the tables. The message gives the count of nets and names the first three. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_OUT_OF_RANGE,
        summary: "driver waveform solve with an unusable slew, level or load axis, timed with the effective capacitance model",
        explanation: "In correlate mode the solve reads the waveform of the driver at the input slew and at the effective capacitance of each piece of the output swing. For these nets the input slew is not a number, or the slew or the load is off an axis of one point, or a threshold of the pin lies outside its levels. The levels are never extrapolated (an input slew or a load outside its axis is continued, see `TIM0436` to `TIM0441`), so the driver is timed with the effective capacitance model of the tables. The message gives the count of nets and names the first three. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_BELOW,
        summary: "driver waveform read below the first load point and continued linearly",
        explanation: "In correlate mode the solve reads the waveform of the driver at the effective capacitance of each piece of the output swing. For these nets at least one of them lies below the first point of the load axis of the waveform. The time at a fixed voltage is affine in the load of a current source (Korshak and Lee, ISQED 2001, eq. 1), so the first cell of the table is continued linearly below its first point and the result is used. The message gives the count of nets and names the first three. A net that is also read above the last point is counted here only. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_ABOVE,
        summary: "driver waveform read above the last load point and continued linearly",
        explanation: "In correlate mode the solve reads the waveform of the driver at the effective capacitance of each piece of the output swing. For these nets at least one of them lies above the last point of the load axis of the waveform and none below the first. The time at a fixed voltage is affine in the load of a current source (Korshak and Lee, ISQED 2001, eq. 1), so the last cell of the table is continued linearly above its last point and the result is used. The message gives the count of nets and names the first three. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_EXTRAPOLATION,
        summary: "continuation of the driver waveform beyond the load axis is no waveform, timed with the effective capacitance model",
        explanation: "In correlate mode a load outside the load axis of the waveform is read by the linear continuation of the end cell of the table. For these nets the continuation gives times at the levels that are not increasing with the level, so it is no waveform and is not used: the driver is timed with the effective capacitance model of the tables. When the input slew is outside its axis as well, the slew alone is tested first (`TIM0441`), so this code means that the load breaks the order. The message gives the count of nets and names the first three. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_SLEW_BELOW,
        summary: "driver waveform read below the first input slew point and continued linearly",
        explanation: "In correlate mode the solve reads the waveform of the driver at the input slew of the arc. For these nets the input slew lies below the first point of the input slew axis of the waveform: an ideal clock gives a clock pin the slew 0, and a port with a driving cell and no input transition does too. The record is read piecewise linearly in the input slew, as the delay tables are, so its first cell is continued linearly below its first point and the result is used, for a fitted driver and for CCS vectors alike. The message gives the count of nets and names the first three. A net that is read above the last point as well is counted in both codes. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_SLEW_ABOVE,
        summary: "driver waveform read above the last input slew point and continued linearly",
        explanation: "In correlate mode the solve reads the waveform of the driver at the input slew of the arc. For these nets the input slew lies above the last point of the input slew axis of the waveform, as in a net that breaks its transition limit. The record is read piecewise linearly in the input slew, as the delay tables are, so its last cell is continued linearly above its last point and the result is used, for a fitted driver and for CCS vectors alike. The message gives the count of nets and names the first three. A net that is read below the first point as well is counted in both codes. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_SLEW_EXTRAPOLATION,
        summary: "continuation of the driver waveform beyond the input slew axis is no waveform, timed with the effective capacitance model",
        explanation: "In correlate mode an input slew outside the input slew axis of the waveform is read by the linear continuation of the end cell of the table. For these nets the continuation gives times at the levels that are not increasing with the level, so it is no waveform and is not used: the driver is timed with the effective capacitance model of the tables. The slew alone is tested first, at the end cell of the load axis, so this code names the slew whatever the load. The message gives the count of nets and names the first three. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WIRE_C_NO_TABLE,
        summary: "no table of the wire capacitance by net length for this kit, signal wires take the layer mean",
        explanation: "The capacitance per um of a signal wire of a placed net is read from a table by the Steiner length of the net, one table per kit (the library whose name starts with the name of the table). This library has none, and `wire.signal_c_ff_per_um` is not set, so the signal wires take the mean capacitance of the routing layers in use (`wire.signal_layer_range`), a flat value that does not depend on the length. The message names the library and the value. Set `wire.signal_c_ff_per_um` to choose the value, or `wire.signal_c_table = none` to take the layer mean on purpose. A table of the kit is made by `cargo xtask wire-fit`. It is given once at the build of a timer with Steiner wires. Severity: note.",
    },
    CodeInfo {
        code: PD_UNREAD,
        summary: "a Prim-Dijkstra knob is set and the wire estimate builds minimum-length trees",
        explanation: "`timing.pd_degree` or `timing.pd_alpha` has a value other than its default, and `timing.estimate_tree` is `min_length`. The wire estimate of the timer (the Steiner wire model, the trees of the stage `buffer` and of the rebuffering) then builds a FLUTE tree at every degree and reads neither knob, so the value changes no estimated wire. The value still applies to the topology of the global router and of its estimate and to the stage wire of the clock tree builders. The message names the knobs that are set and their values. Set `timing.estimate_tree = shallow` to give the estimate the Prim-Dijkstra trees of the two knobs, or leave it when the value is meant for the router. It is given at each build of a timer with Steiner wires. Severity: note.",
    },
    CodeInfo {
        code: WIRE_NO_DETOUR,
        summary: "no detour factor by sink count for this kit, signal wires take the Steiner length",
        explanation: "The estimate of a placed signal net multiplies the length of its minimum Steiner tree by a detour factor of its number of sinks, the routed length over the Steiner length of the routed nets of the kit, read from the table file of the kit (the library whose name starts with the name of the table). This library has no such factors and `wire.signal_detour_by_sinks` gives none, so every signal net takes the factor 1: the Steiner length itself, which is at or below the routed length of a net of several sinks, so the estimated wire load is low. The message names the library. Give the factors of the kit in `wire.signal_detour_by_sinks` (rows `SINKS:FACTOR`), fitted with `cargo xtask wire-fit` on routed designs of the kit; the row `1:1` states the factor 1 as a choice and gives no note. Severity: note.",
    },
    CodeInfo {
        code: WIRE_DETOUR_ROW,
        summary: "row of the detour factor of signal nets by sink count malformed",
        explanation: "Each row of `wire.signal_detour_by_sinks` is `SINKS:FACTOR`: the lowest sink count of a class, a whole number, and the routed length over the Steiner length of that class, a finite number above 0. The first row is at one sink and the sink counts increase from row to row. A row breaks that. The message names the row and what is wrong with it. Severity: error.",
    },
    CodeInfo {
        code: WIRE_C_NO_LAYER_MEAN,
        summary: "no layer mean of the wire capacitance, a wire without a net length takes the last row of the kit table",
        explanation: "The resistance of signal wires is the user's and their capacitance comes from the table of the kit by net length. A wire that has no net length (a rate per um that plans a repair before a net exists, and the clock estimate when it has no knobs of its own and the kit has no clock row) then takes the mean capacitance of the routing layers. In this library the routing layers give no mean (a routing layer has no resistance or capacitance, or none has a direction), and such a wire takes the rate of the last row of the table, that of the longest nets. The message names the library, the reason the mean could not be made and the rate. The nets with a length are not affected. To choose the value, set `wire.signal_c_ff_per_um`, which takes the place of the table for every length. Severity: note.",
    },
    CodeInfo {
        code: WIRE_NO_SLOPE,
        summary: "no rise of the wire capacitance with the wire density, the capacitance per um is the same at every density",
        explanation: "A routed wire couples to its neighbours on the same layer, so its capacitance per um is higher where more tracks are used. The estimate of a placed signal net can take that rise: the capacitance per um of its detoured length plus `wire.signal_c_slope_ff` times the density of wire around the net. No slope is set, so the term is left out and every signal net takes the same capacitance per um at every wire density, which is low where the wires are dense and high where they are sparse, when the rate is right in the sum. The density map is not built either. The message names the library. Set `wire.signal_c_slope_ff` and `wire.signal_density_tile_um`, a pair fitted on the extraction of a routed result of the same placed design; a value of 0 states the flat rate as a choice and gives no note. It is given at each build of a timer with Steiner wires. Severity: note.",
    },
    CodeInfo {
        code: WIRE_SLOPE,
        summary: "slope of the wire capacitance over the wire density below 0 or not finite",
        explanation: "`wire.signal_c_slope_ff` is the rise of the capacitance per um of signal nets in fF for each um of wire per square um around the net: a finite number of 0 or more, or -1 for unset. The value is below 0 and not -1, or not finite. A negative slope would give a dense region less capacitance per um than a sparse one, against the coupling that the term stands for. The message names the value. Severity: error.",
    },
    CodeInfo {
        code: WIRE_TILE,
        summary: "slope of the wire capacitance over the wire density set with no tile of the map",
        explanation: "`wire.signal_c_slope_ff` is above 0 and `wire.signal_density_tile_um` is not set (-1). The wire density is read from a map that spreads the half perimeter of each net over the box of its pins, on tiles of that side. For a net smaller than a tile the density scales with the tile, so a slope is only meaningful with the tile it was fitted at, and the two are one fitted pair; the tile has no default. The message names the slope. Set both knobs to the pair fitted for the kit and the placement flow on the extraction of a routed result of the same placed design. Severity: error.",
    },
    CodeInfo {
        code: STORED_RC_LOOP,
        summary: "stored RC network with a loop of resistors",
        explanation: "The RC network stored for these nets has more resistors than a tree has, so a path of wire closes on itself (routed wire with a redundant piece, or a mesh). The timer does not drop a resistor: it solves the network as it is (the first two moments of the voltage at every node with the driver as ground, the Elmore delay of each sink and the pi model of the driving point), so a sink delay is the exact first moment of the network. A network without a loop is read in two sweeps from the driver and gives the same values. The message gives the count and names the first nets, to look at their routing. Severity: note.",
    },
    CodeInfo {
        code: WAVE_NO_CONVERGE,
        summary: "driver waveform solve did not converge, timed with the effective capacitance model",
        explanation: "In correlate mode the solve of the driver waveform on the pi of the net iterates the effective capacitance of each piece of the output swing, and then the cumulative effective capacitance that the delay is read at, until each changes by no more than a thousandth between trials or rounds, within a most number of trials of a piece and of rounds of the delay. For these nets one of them did not reach that within the most, or a capacitance or a time of the iteration was not finite or not positive (the example then reads no usable iterate). The driver is timed with the effective capacitance model of the tables. The message gives the count of nets and names the first three with the relative residual. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_THRESHOLDS,
        summary: "driver pin thresholds not usable for a waveform, timed with the effective capacitance model",
        explanation: "In correlate mode the solve needs the thresholds of the output pin of the driver as `0 < lower slew < output < upper slew < 1` of the swing and a derate above 0. For these nets the thresholds of the pin (the library or the pin) do not satisfy that, so the driver is timed with the effective capacitance model of the tables. The message gives the count of nets and names the first three. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: WAVE_SHAPE,
        summary: "driving-point waveform not available for the sinks, sinks timed with the driver resistance",
        explanation: "In correlate mode the sinks of a net see the driving-point waveform of the waveform solve of the driver arcs at the merged driver slew, through the pole of each sink. For these nets no arc of the driver gave one at that slew (the slew or a capacitance of the solve lies outside the axes of the waveform, the solve did not converge, or the current at the upper slew threshold is not positive), so the sinks see the ramp of the driver slew behind the driver resistance, as with the effective capacitance model. The driver itself is not affected. The message gives the count of nets and names the first three. It is given once at the end of an update. Severity: note.",
    },
    CodeInfo {
        code: DRIVE_RES,
        summary: "sinks timed without the driver resistance: the driver's tables give none",
        explanation: "On a net whose sink waveform is solved (an Elmore delay of the sink of at least a thousandth of the driver slew), the waveform at a sink is the ramp of the driver model behind its driver resistance, through the driving point and the pole of the sink. The resistance comes from the tail of the table of the driver arcs at the total load of the net. For these nets no arc of the driver gave a finite positive resistance (no table for the edge, or a table extrapolated far beyond its axes), so the waveform at the driving point is the ramp of the driver slew itself, which leaves out the tail that the resistance of the net gives it: the sink slew is lower. The message gives the count and names the first nets. Severity: note.",
    },
    CodeInfo {
        code: DRIVER_WAVE,
        summary: "driving-point waveform of the effective capacitance model not usable",
        explanation: "On a net whose pi model has a resistance, the driver slew is the table slew at the effective capacitance scaled by the driving-point waveform of the model: the ramp of the driver behind its resistance into the pi, against the same ramp into the effective capacitance. For these nets that waveform gave a value that is not finite, so the driver slew is the table slew at the effective capacitance, which leaves out the slowing of the waveform by the far capacitance. The delay is not affected. The message gives the count and names the first nets. Severity: note.",
    },
    CodeInfo {
        code: LAYER_RANGE_COUNT,
        summary: "layer range knob with neither none nor two names",
        explanation: "A layer range knob (`wire.signal_layer_range`, `wire.clock_layer_range`) is a list of no name, for every routing layer, or of two names, the lowest and the highest routing layer in use. The list has another number of names. The message names the knob and the number. Severity: error.",
    },
    CodeInfo {
        code: LAYER_RANGE_UNKNOWN,
        summary: "layer range names no routing layer of the library",
        explanation: "A layer range knob (`wire.signal_layer_range`, `wire.clock_layer_range`) names a layer that is not a routing layer of the technology of the first library: the name is not in the stack, or it is a cut or another layer that is not routing. The message names the knob and the name and lists the routing layers from the lowest. Severity: error.",
    },
    CodeInfo {
        code: LAYER_RANGE_ORDER,
        summary: "layer range from a higher to a lower layer",
        explanation: "The first name of a layer range knob (`wire.signal_layer_range`, `wire.clock_layer_range`) is the lowest routing layer in use and the second the highest. The first is above the second in the layer order of the technology. The message names the knob and both layers. Swap them. Severity: error.",
    },
    CodeInfo {
        code: VIA_NO_R,
        summary: "cut layer of a via stack of the signal wires without resistance",
        explanation: "The resistance of a signal wire is computed per segment: the resistance per micron of one routing layer per direction, and the via stack between two layers where a path changes layer or reaches a pin. A stack is one cut of every cut layer between its two routing layers, and a cut layer of a stack has no resistance in the library. Such a layer counts 0 kOhm, so the wires carry less resistance than the technology has. The message names the pin layer, the layer of each direction and the cut layers without a value. Give the values with the `lib.build` parameter `via_rc`, or set `wire.signal_r_kohm_per_um` to give the wires one rate per micron with no via. It is given once at the build of a timer with Steiner wires. Severity: warning.",
    },
    CodeInfo {
        code: NO_CUT_LAYER,
        summary: "no cut layer between two routing layers of a via stack of the signal wires",
        explanation: "The resistance of a signal wire is computed per segment, with a via stack between two routing layers where a path changes layer or reaches a pin. A stack is one cut of every cut layer between its two routing layers, and the layer list of the library has no cut layer between two of those routing layers. That stack counts 0 kOhm, so the wires carry less resistance than the technology has. The message names each pair of routing layers. Read a technology LEF that has the cut layers, or set `wire.signal_r_kohm_per_um` to give the wires one rate per micron with no via. It is given once at the build of a timer with Steiner wires. Severity: warning.",
    },
    CodeInfo {
        code: SEGMENT_LAYER_NO_R,
        summary: "routing layer of a direction of the signal wires without resistance",
        explanation: "The resistance of a signal wire is computed per segment, on one routing layer per direction: the lowest horizontal and the lowest vertical routing layer of `wire.signal_layer_range`, or, with no range, above the lowest routing layer, which holds the pins. One of the two layers has no resistance per micron in the library. The message names the layer. Give the value with the `lib.build` parameter `layer_rc`, set the range so that it starts above the layer, or set `wire.signal_r_kohm_per_um` to give the wires one rate per micron with no via. Severity: error.",
    },
    CodeInfo {
        code: TABLE_NO_SOURCE,
        summary: "timing.wire = table and the command has no source of the tables",
        explanation: "`timing.wire = table` times the wires with the estimate from the extraction tables of the library and the global route of the design. The command that builds the timer has to give it the source that builds the tables (the session does for every command of a step); this timer was built by a caller that did not. Use `timing.wire = steiner`, or run the command in a step. Severity: error.",
    },
    CodeInfo {
        code: WIRE_CLOCK_AS_SIGNAL,
        summary: "the nets of the clock network take a rate per um of the signal wires",
        explanation: "A net of the clock network with a wire on the estimate takes its resistance and capacitance per um from `wire.clock_r_kohm_per_um` and `wire.clock_c_ff_per_um`, else from the layers of `wire.clock_layer_range`, else its capacitance from the clock row of the kit (the library whose name starts with the name of the stored file) and its resistance from the lowest horizontal and vertical routing layer above the pin layer. No knob is set, and the kit has no clock row, or its layers give no resistance. The nets then take the rates of the signal wires, with no via: both without a clock row, the resistance alone when only the layers fail. Routed clock nets can use other layers than signal nets, so the latency and the skew of the clock can be wrong. The message names the library and gives the rates. Set the two `wire.clock_` values or `wire.clock_layer_range`; a clock row of a kit is made by `cargo xtask wire-fit`. It is given at the build of a timer that has such a net, and by the clock tree builder; an ideal clock network has no wire and no note. Severity: note.",
    },
    CodeInfo {
        code: SEGMENT_NO_LAYER,
        summary: "no routing layer of a direction for the signal wires",
        explanation: "The resistance of a signal wire is computed per segment, on one routing layer per direction: the lowest horizontal and the lowest vertical routing layer of `wire.signal_layer_range`, or, with no range, above the lowest routing layer, which holds the pins. Those layers have no horizontal or no vertical layer. The message names the direction and says whether a range is set. Set a range that holds a layer of each direction, or set `wire.signal_r_kohm_per_um` to give the wires one rate per micron with no via. Severity: error.",
    },
    CodeInfo {
        code: WIRE_RC_HALF,
        summary: "wire RC with only one of resistance and capacitance",
        explanation: "One of `wire.clock_r_kohm_per_um` and `wire.clock_c_ff_per_um` is set and the other is not, so the clock estimate has no complete unit RC. The two signal knobs are independent: each replaces its own source. The message names the knob that is missing. Set both, or neither (-1 is unset). Severity: error.",
    },
    CodeInfo {
        code: WIRE_RC_RANGE,
        summary: "wire RC knob negative but not -1",
        explanation: "A resistance or capacitance knob of the explicit wire RC (`wire.signal_r_kohm_per_um`, `wire.signal_c_ff_per_um`, `wire.clock_r_kohm_per_um`, `wire.clock_c_ff_per_um`) is below 0 and not -1. -1 means unset and every other value must be at least 0. The message names the knob and the value. Severity: error.",
    },
    CodeInfo {
        code: PIN_UNPLACED,
        summary: "pin without a location under the steiner wire model",
        explanation: "`timing.wire = steiner` builds a tree from the pin locations of each net \
                      and a pin of the net has none: its instance or port is not placed. The \
                      message names the pin and the net. Place the design, or set \
                      `timing.wire = none`. Severity: error.",
    },
    CodeInfo {
        code: WIRE_RC_AND_MODEL,
        summary: "wire RC knob on a library with a model of its wires",
        explanation: "The library was built with `rc_model`, so the resistance and capacitance of its wires come from that model only, and a knob of the namespace `wire` gives another value: an explicit resistance or capacitance of signal or clock wires, the rise of the capacitance with the wire density, or the stub of a sink pin. The message names the knobs. Leave them unset, or use a library without a model. The layer ranges and the detour factors are no wire data and stay allowed. Severity: error.",
    },
    CodeInfo {
        code: NO_STACK_C,
        summary: "via stack of signal wires without a part of its capacitance",
        explanation: "The library was built with `rc_model`, and the estimate of signal wires has the ends of the wires and the landings at each via from that model. The model leaves out a layer of the stacks (that of the pins, for example), has no number for the end of a wire of a layer, or does not say what the layer and the next one are to each other, so this part counts 0 and the estimate is low. The message names the layers. Severity: warning.",
    },
    CodeInfo {
        code: LAYER_NO_RC,
        summary: "routing layer without resistance, capacitance or direction",
        explanation: "The unit resistance and capacitance of a direction are the mean over the \
                      routing layers in use (`wire.signal_layer_range`, or `wire.clock_layer_range` for the nets of the clock network; no range is every routing layer). A layer in use has no resistance \
                      per micron, no capacitance per micron, or a direction that is neither \
                      horizontal nor vertical. The message names the layer and what is \
                      missing. Give the values with the `lib.build` parameter `layer_rc`, or set the layer range \
                      so that it leaves the layer out. Severity: error.",
    },
    CodeInfo {
        code: WIRE_NOT_PLACED,
        summary: "steiner wire model needs a placed design",
        explanation: "`timing.wire = steiner` reads the pin locations, and the design does not \
                      have the fact `placed`. The message names the fact. Place the design, or \
                      set `timing.wire = none`. Severity: error.",
    },
    CodeInfo {
        code: PI_FALLBACK,
        summary: "nets timed as lumped capacitance: pi model not usable",
        explanation: "The pi model of a net comes from the first three moments of its driving \
                      point admittance. For these nets the moments gave a pi with a negative or \
                      non-finite element, so the driver sees the total capacitance of the \
                      net. The message gives the count and \
                      names the first nets. Severity: note.",
    },
    CodeInfo {
        code: CEFF_FALLBACK,
        summary: "nets timed as lumped capacitance: effective capacitance not usable",
        explanation: "The solve for the effective capacitance of these nets met a value that is \
                      not finite, or the Jacobian of the inner solve of the driver ramp was \
                      singular, so the driver sees the total capacitance of the net. The \
                      message gives the count and names the first nets. Severity: note.",
    },
    CodeInfo {
        code: CEFF_NO_CONVERGE,
        summary: "effective capacitance solve did not converge",
        explanation: "The safeguarded iteration for the effective capacitance of these nets \
                      ended after `timing.ceff_iterations` steps with a residual above the \
                      tolerance, or found no root between the near capacitance and the total; \
                      the best iterate (the smallest residual) is the effective capacitance. \
                      Or the inner solve of the driver ramp did not reach its bound, and the \
                      driver sees the total capacitance. The driver delay and slew of these \
                      nets are less certain. The message gives the count and names the first \
                      nets, with the residual in fF for the first case. Raise \
                      `timing.ceff_iterations`, or report the nets. Severity: note.",
    },
    CodeInfo {
        code: CEFF_NO_TABLE,
        summary: "delay table has no value at a load of the effective capacitance solve",
        explanation: "The solve for the effective capacitance of these nets needs the delay \
                      and slew of the driver arc at loads between the near capacitance and \
                      the total of the net, and the arc has no table for the output edge at \
                      one of them. The driver sees the total capacitance of the net. The \
                      message gives the count and names the first nets. Severity: note.",
    },
    CodeInfo {
        code: SINK_FALLBACK,
        summary: "sinks timed at their Elmore delay: waveform solve not usable",
        explanation: "The one-pole response of a sink to the driver waveform gave a crossing \
                      time that is not finite. The wire delay of the sink is its Elmore delay \
                      and its slew is the driver slew. The message gives the count and names \
                      the first nets. Severity: note.",
    },
    CodeInfo {
        code: NO_DIRECTION_LAYER,
        summary: "no routing layer of a direction",
        explanation: "The routing layers in use (`wire.signal_layer_range`, or `wire.clock_layer_range` for the \
                      nets of the clock network) have no horizontal layer or no vertical layer, so \
                      one unit resistance and capacitance cannot be formed. The message names \
                      the direction. Widen the layer range, or add the layers to the technology \
                      file. Severity: error.",
    },
    CodeInfo {
        code: GEN_MASTER_UNCLEAR,
        summary: "generated clock with several candidate master clocks",
        explanation: "More than one clock that could be the master of a generated clock (the \
                      clocks of its `-master_clock`, or every clock defined before it when it \
                      has none) reaches its `-source` pins, so the clock its edges come from \
                      is not known. The message names the generated clock and the clocks. \
                      Name one clock with `-master_clock`. Severity: error.",
    },
    CodeInfo {
        code: GEN_SOURCE_UNREACHED,
        summary: "master clock does not reach the source of a generated clock",
        explanation: "No clock that could be the master of a generated clock (the clocks of \
                      its `-master_clock`, or every clock defined before it when it has none) \
                      reaches all its `-source` pins through the clock network: nets, \
                      buffers, inverters and clock gates. The edges of a generated clock come \
                      from its master, read at the source pin, so the clock cannot be made. \
                      The message names the generated clock and the first source pin. \
                      Severity: error.",
    },
    CodeInfo {
        code: GROUPS_SINGLE,
        summary: "clock groups command with one group",
        explanation: "A `set_clock_groups` names one `-group`. The timer reads two or more \
                      groups as clocks with no paths between groups and has no held source for \
                      the meaning of a single group, so it does not guess it. Name the other \
                      clocks in a second group. Severity: error.",
    },
    CodeInfo {
        code: GROUPS_ALLOW_PATHS,
        summary: "clock groups with `-allow_paths`",
        explanation: "A `set_clock_groups` has `-allow_paths`, which the timing spec does not \
                      support. The timer refuses it instead of dropping the groups or the \
                      paths. Remove the option or the command. Severity: error.",
    },
    CodeInfo {
        code: CLOCK_AT_DATA,
        summary: "clock stops being a clock at a pin that leads to no clock pin",
        explanation: "The clock network follows nets and the combinational arcs of cells \
                      (buffers, inverters, gates and the clock to gated clock arc of clock \
                      gates) to the clock pins; through a gate only where the gate leads to a \
                      clock pin. This clock reaches a pin where it goes no further as a clock: \
                      a data pin or an asynchronous pin of a register, the data pin of a latch, \
                      a pin with a check, or the input of a gate that leads to no clock pin. \
                      The clock stops being a clock there: from that pin on it is data that \
                      launches at the edge of the clock plus its source latency and the delay \
                      of the cells and nets from its source to the pin (an ideal clock too; its \
                      network latency is for clock pins only), and is timed through the logic \
                      behind it. The message names the clock and the pin. Severity: warning.",
    },
    CodeInfo {
        code: CLOCK_NON_UNATE,
        summary: "clock through a non-unate arc",
        explanation: "The clock goes through a cell arc that is neither positive nor negative \
                      unate, so a pin behind it sees both edges of the clock as rising and as \
                      falling edges. The message gives the count and names the first output \
                      pins. Severity: note.",
    },
    CodeInfo {
        code: TIED_ONLY,
        summary: "endpoints not timed: only constant nets reach them",
        explanation: "Every path into these endpoints starts at a constant: a net tied to 0 or \
                      1, or a net driven by a tie cell (an output whose function has no \
                      variable). The arcs of such a net are disabled, so the endpoints have no \
                      arrival and no slack, and they never enter the worst or total negative \
                      slack. Constants are not propagated through logic. The message gives the \
                      count and names the first ten. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_WAVEFORM_BAD,
        summary: "clock period or waveform not usable",
        explanation: "The period of the clock is not a positive finite number, or its waveform \
                      does not hold two finite edge times in strictly increasing order that \
                      fit one period (the second edge is before the first edge plus the \
                      period, so both pulses have a width). The message names the clock and \
                      the fault. Severity: error.",
    },
    CodeInfo {
        code: CLOCK_MULTI_PULSE,
        summary: "clock with more than one pulse per period",
        explanation: "The waveform of the clock has more than two edges. The timer supports \
                      one rising and one falling edge per period. The message names the \
                      clock and the number of edges. Severity: error.",
    },
    CodeInfo {
        code: GEN_SOURCE_BOTH,
        summary: "master clock reaches a generated clock source with both polarities",
        explanation: "The master of a generated clock reaches one of its `-source` pins \
                      through a non-unate arc, so a rising edge of the master is both a rising and a \
                      falling edge at the pin. The edges of a generated clock are counted on the \
                      master as the source pin sees it, so they are not known. The message names \
                      the generated clock and the pin. Severity: error.",
    },
    CodeInfo {
        code: GEN_TOO_FINE,
        summary: "generated clock edges too fine to hold exactly",
        explanation: "The timer holds the period and the edges of every clock exactly, as whole \
                      multiples of a fraction of a femtosecond that the `-multiply_by` factors \
                      of the chain of masters set. Here that fraction would be finer than \
                      2^-40 fs, or a time would not fit 128 bits, so the setup and hold \
                      relations could not be exact. The message names the generated clock. \
                      Severity: error.",
    },
    CodeInfo {
        code: GEN_SOURCE_OPPOSITE,
        summary: "master clock reaches two generated clock sources with opposite polarities",
        explanation: "A generated clock has several `-source` pins, and its master reaches one \
                      of them through a path that keeps its edges and another through a path \
                      that inverts them. The edges of a generated clock are counted on the \
                      master as the source pins see it, so they are not known. The message \
                      names the generated clock, the master and the two pins. Severity: error.",
    },
    CodeInfo {
        code: RELATION_TOO_FINE,
        summary: "clock pair relation cannot be exact",
        explanation: "The setup and hold relation of two clocks is computed on the finest \
                      fraction of a femtosecond that either clock is held in. For this pair \
                      the times on that fraction do not fit 128 bits, for example a long \
                      period against a clock multiplied many times, so the relation cannot \
                      be exact and the timer stops. The message names the two clocks. \
                      Severity: error.",
    },
    CodeInfo {
        code: CLOCK_FILTER_DEFINES,
        summary: "register set by a clock in the definition of a clock",
        explanation: "A `create_clock` or `create_generated_clock` takes an `all_registers` \
                      query with `-clock`, `-rise_clock` or `-fall_clock` in one of its object \
                      lists. The registers a clock reaches come from the clock network, which \
                      is traced from the clocks the file defines, so the list would depend on \
                      the clock it defines. The message names the command. Name the pins \
                      directly, or select them without a clock filter. Severity: error.",
    },
    CodeInfo {
        code: UNCONSTRAINED,
        summary: "endpoints not timed: no capture clock",
        explanation: "These endpoints have no capture clock: a register whose clock pin no \
                      clock reaches, or an output port without an output delay. They have no \
                      slack and never enter the worst or total negative slack. The message \
                      gives the count and names the first ten. Severity: note.",
    },
    CodeInfo {
        code: COMMON_PERIOD_LONG,
        summary: "clocks with a long common period",
        explanation: "The least common period of these two clocks is more than 1000 times the \
                      larger of their periods (a factor that is ours and proposed), so the \
                      closest launch and capture edges of the pair are near and every \
                      path between the clocks is checked against that small spacing. The \
                      message names the clocks, the common period and the spacing. Check that \
                      the periods are meant, or declare the clocks asynchronous. Severity: \
                      note.",
    },
    CodeInfo {
        code: CHECK_KIND_MISSING,
        summary: "endpoints checked for setup only or hold only",
        explanation: "These endpoints have a slack for one of setup and hold and none for the \
                      other, for example an output port with a maximum output delay only, or \
                      a register whose library cell has a setup arc and no hold arc. The \
                      message names the kind that is missing, gives the count and names the \
                      first ten. Severity: note.",
    },
    CodeInfo {
        code: INPUT_DELAY_DROPPED,
        summary: "input delay dropped: driving cell has no table for the edge",
        explanation: "An input port has an input delay for an edge, but its driving cell has no \
                      delay table for that edge, so the port has no arrival for it and paths \
                      from it are not timed. The message gives the count and names the first \
                      ports. Severity: warning.",
    },
    CodeInfo {
        code: ARC_MODEL_BAD,
        summary: "cell arc without a library cannot be timed",
        explanation: "A source gave a cell arc as a line in gain. The gain needs the input \
                      capacitance of a library pin, which the source does not give, so the \
                      timer cannot evaluate the arc. Give the arc a library cell. The message \
                      gives the number of arcs. Severity: error.",
    },
    CodeInfo {
        code: PRESET_CLEAR_OFF,
        summary: "asynchronous preset and clear arcs not timed",
        explanation: "The design has cell arcs from an asynchronous preset or clear pin to an \
                      output. With `timing.preset_clear_arcs` false (the default, as in the \
                      documented default of OpenSTA) they are left out of the graph, so no path \
                      goes through them; a reset path ends at the preset or clear pin. Set the \
                      knob to time them as delay arcs. The message gives the count and names \
                      the first arc. Severity: note.",
    },
    CodeInfo {
        code: CONSTANTS_PROPAGATED,
        summary: "constants propagated through the logic",
        explanation: "The values of tie cells, of nets tied in the design and of \
                      `set_case_analysis` were carried through the combinational cells by their \
                      Liberty functions. A net whose driver is constant under them is a \
                      constant net, and a cell arc is disabled when its output is constant or \
                      its input cannot change the output under the constants of the other \
                      inputs, so no path is timed through it. The message gives the number of \
                      nets that became constant through logic, of sink pins that case analysis \
                      set, and of cell arcs and net arcs disabled. Values do not pass registers \
                      or latches. Severity: note.",
    },
    CodeInfo {
        code: CASE_CONFLICT,
        summary: "case analysis value differs from the constant of the pin",
        explanation: "A `set_case_analysis` value is on a pin that a tie cell, a tied net or \
                      another command already holds at the other value. The value of the \
                      command is used. The message gives the count and names the first pins. \
                      Severity: warning.",
    },
    CodeInfo {
        code: CASE_UNCONNECTED,
        summary: "case analysis on a pin with no net",
        explanation: "A `set_case_analysis` names a pin or port that is on no net, so the \
                      value reaches nothing and is not applied. The message gives the count \
                      and names the first pins. Severity: note.",
    },
    CodeInfo {
        code: BIDIRECT_SPLIT,
        summary: "bidirectional pins timed as a driver and a receiver",
        explanation: "The port of a pad is bidirectional, and so is the pin of the pad cell \
                      on its net. A path that the cell drives into the pin does not go on \
                      from the pin into the cell: the pin is a driver and a receiver apart, \
                      as OpenSTA does when `sta_bidirect_inst_paths_enabled` is off. The \
                      cell arcs into the pin end at its driver, which drives the port (an \
                      endpoint of the output delay) and the other loads of the net, and the \
                      paths that the port feeds go through the pin into the cell. The message \
                      gives the count of the pins and names the first. The knob \
                      `timing.bidirect_inst_paths` turns the paths into the cell on, and the \
                      loops that follow are broken (`TIM0103`). Severity: note.",
    },
    CodeInfo {
        code: NO_LAUNCH,
        summary: "endpoints not timed: no launch reaches them",
        explanation: "These endpoints have a capture clock, but no startpoint with a clock \
                      or an input delay reaches them, so they have no arrival and no slack. \
                      They never enter the worst or total negative slack. The message gives \
                      the count and names the first ten. Severity: note.",
    },
    CodeInfo {
        code: LATCH_UNSETTLED,
        summary: "latch time borrowing did not settle",
        explanation: "The time borrowing of latches is an iteration of rounds, each a forward \
                      pass and the departures of every latch from it, that stops when a round \
                      changes no departure. Here the departures still changed after as many \
                      rounds as there are latches plus `timing.latch_iterations`, for example \
                      around a loop of latches whose slews settle slowly. The values behind \
                      those latches are not final, so every endpoint in their fan-out is not \
                      timed: it has no slack and is counted with the endpoints not timed. The \
                      message gives the number of rounds, of latches that still changed and of \
                      endpoints not timed, and names the first ten latches. Raise \
                      `timing.latch_iterations` or check the loop. Severity: warning.",
    },
    CodeInfo {
        code: LATCH_LOOP_CLIPPED,
        summary: "latch loop with no fixed point: borrow clipped at the window end",
        explanation: "After one round of the time borrowing iteration per latch, the late \
                      departure of these latches still rose. A loop of latches whose delay is \
                      more than its clock allows has no solution (SS92 Lemma 2.7): each round \
                      would push the departure later. The timer clips the departure at the end \
                      of the borrow window (the closing edge less setup and uncertainty, SS92 \
                      Section 5), so the setup check of the latch fails, and goes on. The \
                      failure is in the worst and total negative slack. The message gives the \
                      count and names the first ten latches. Severity: warning.",
    },
    CodeInfo {
        code: CHECK_NOT_DONE,
        summary: "pins with checks the timer does not do",
        explanation: "These pins have library checks of a kind the timer does not do: \
                      recovery and removal, or minimum pulse width and non-sequential \
                      checks. The checks are not done, so the pins are not checked \
                      and never count as passing. One message per kind names the kind, \
                      gives the count and names the first ten pins. Severity: note.",
    },
    CodeInfo {
        code: IDEAL_NET_PROPAGATE,
        summary: "set_ideal_network names a net without -no_propagate",
        explanation: "A net named by `set_ideal_network` without `-no_propagate` is taken as \
                      if the option were given: the net and its load pins are ideal and the \
                      network does not go on through cells. To follow cells, name the driver \
                      pin or port. The message gives the count and names the first three \
                      nets. Severity: warning.",
    },
    CodeInfo {
        code: NETWORK_LATENCY_VOID,
        summary: "network latency of a propagated clock ignored",
        explanation: "A propagated clock is timed through its network, and the propagated \
                      delay takes the place of the network latency of the constraints (BC09 \
                      section 7.2). A `set_clock_latency` without `-source` on a propagated \
                      clock, or on a pin that only propagated clocks reach, is therefore \
                      ignored; its source latency stays. The message names the clock or the \
                      pin. Severity: note.",
    },
    CodeInfo {
        code: GEN_SOURCE_LATENCY_VOID,
        summary: "source latency of a generated clock with a propagated master ignored",
        explanation: "The source latency of a generated clock models the path from the \
                      definition of its master to its own pins (BC09 section 7.3). With a \
                      propagated master the timer computes that path, so a `set_clock_latency \
                      -source` on the generated clock is ignored and the segment is not \
                      counted twice. The message names the generated clock. Severity: note.",
    },
    CodeInfo {
        code: ANNOT_PIN_GONE,
        summary: "latency annotations on pins that are not in the design left out",
        explanation: "A latency annotation (the extension `latency_annotations`) names its pin \
                      by instance path and pin name. When no pin of that name is in the \
                      timed design, for instance because the cell was removed, the entry has \
                      no effect. The message gives the count and names the first three pins. \
                      The entry stays in the table and counts again when the pin comes back. \
                      Severity: note.",
    },
    CodeInfo {
        code: ANNOT_CLOCK_GONE,
        summary: "latency annotations on clocks that are not defined left out",
        explanation: "A latency annotation names the clock it applies to. When the constraints \
                      define no clock of that name, the entry has no effect. The message gives \
                      the count and names the first three entries with their pins. The entry \
                      stays in the table and counts again when the clock is defined. \
                      Severity: note.",
    },
    CodeInfo {
        code: PROPAGATED_PIN_SOURCE,
        summary: "propagated clock defined on a pin that is not a port",
        explanation: "A propagated clock starts at its source with slew 0 at a pin that is not \
                      a port, the slew of an ideal clock: the timer does not time the cell that \
                      drives the pin for it. At a port the slew is that of the port (its driving \
                      cell or input transition). The message names the clock and the pin. \
                      Severity: note.",
    },
    CodeInfo {
        code: IDEAL_NET_NO_DRIVER,
        summary: "set_ideal_network names a net with no driver",
        explanation: "A net named by `set_ideal_network` has no driver pin or port, so there \
                      is no source to make ideal and the command does nothing for the net. The \
                      message gives the count and names the first three nets. Severity: \
                      warning.",
    },
    CodeInfo {
        code: IDEAL_STOPS,
        summary: "ideal network stops at sequential cells",
        explanation: "The ideal network of `set_ideal_network` follows nets and the \
                      combinational arcs of cells whose other inputs are ideal, constant or \
                      unconnected. It reaches pins of registers, latches or other cells with \
                      checks (clock, data, set and reset pins) and stops there: the pin is \
                      ideal, the paths behind the cell are timed normally. The message gives \
                      the count of pins and names the first three. Severity: note.",
    },
    CodeInfo {
        code: GATING_NOT_CHECKED,
        summary: "pins that gate a clock in a plain cell are not checked",
        explanation: "A clock passes a cell that is not a library clock gate (an and or or gate \
                      of a clock gate built from a latch and a gate, a mux), and other inputs \
                      of the cell meet the clock there. The gated clock is clock network and \
                      carries no data, so the paths to these gating pins end at them, and the \
                      clock gating checks of the pins are not done (#848): the pins are not \
                      checked and never count as passing. The message gives the count and \
                      names the first three pins. Severity: note.",
    },
    CodeInfo {
        code: GROUPS_ONLY,
        summary: "endpoints not timed: only paths between exclusive clocks reach them",
        explanation: "Every launch that reaches these endpoints is of a clock in another \
                      group of a `set_clock_groups` than every capture clock of the endpoint, \
                      so no path into them is timed (for example the first flop of a \
                      synchroniser between asynchronous clocks). They have no slack and never \
                      enter the worst or total negative slack. The message gives the count \
                      and names the first ten. Severity: note.",
    },
    CodeInfo {
        code: FALSE_ONLY,
        summary: "endpoints not timed: only false paths reach them",
        explanation: "Every path that reaches these endpoints and has a capture clock is a \
                      false path of a `set_false_path`, so no check is done there. They have \
                      no slack and never enter the worst or total negative slack. The message \
                      gives the count and names the first ten. Severity: note.",
    },
    CodeInfo {
        code: EXC_STATES_OVER,
        summary: "more exception states than timing.exc_states allows",
        explanation: "Timing exceptions split the tags of the paths they track into exception \
                      states, and an update needed more of them than the knob \
                      `timing.exc_states` allows. The update stops. The message gives the \
                      limit. Use clocks or cells in the `-from` lists instead of many pins, \
                      fewer `-through` lists, or raise the knob. Severity: error.",
    },
    CodeInfo {
        code: EXC_STATES,
        summary: "exception states and tags of an update",
        explanation: "The timing exceptions of the design split the tags of the paths they \
                      track: the message gives the number of exception states (the empty one \
                      included), the number of tags and the limit of `timing.exc_states`. \
                      Given once per update when there is an exception state other than the \
                      empty one. Severity: note.",
    },
    CodeInfo {
        code: REPORT_DIR,
        summary: "report directory or file cannot be written",
        explanation: "`timing.report` could not create its output directory or write one of \
                      its files (`summary.txt`, `paths.txt`, `paths.json`, `endpoint_slacks.tsv`). \
                      The message names \
                      the file and the system error. Nothing of the design changes. \
                      Severity: error.",
    },
    CodeInfo {
        code: REPORT_PARAM,
        summary: "report parameter out of range",
        explanation: "A parameter of `timing.report` has a value the report cannot use: more \
                      decimals than 12, or slack bins that are not finite numbers in ascending \
                      order. The message names the parameter and the value. Severity: error.",
    },
    CodeInfo {
        code: NO_OWN_CHECK,
        summary: "paths without a capture: the logic behind the endpoint sets the required time",
        explanation: "These paths end at a pin that has a check or an output delay, but the \
                      required time of the path is set by logic behind the pin (a bidirectional \
                      port that also drives other cells), not by the check. The path is shown \
                      without a capture side. The message gives the number of paths and of pins \
                      and names the first ten pins. Severity: note.",
    },
    CodeInfo {
        code: DRC_TRANSITION,
        summary: "slew above the transition limit",
        explanation: "The slew at one or more pins is above the limit of the pin: the tighter of \
                      the Liberty `max_transition` of the pin (else the `default_max_transition` \
                      of the library) and the SDC `set_max_transition` limits that apply to it. \
                      The message gives the number of pins, and for the worst one (the largest \
                      excess) the pin, the edge, the value in ps, the limit in ps and the source \
                      of the limit. The command output lists every pin. Severity: warning.",
    },
    CodeInfo {
        code: DRC_CAPACITANCE,
        summary: "load above the capacitance limit",
        explanation: "The load that a driver pin sees (the input pins of the net, the port loads \
                      and the wire) is above the \
                      limit of the pin: the tighter of the Liberty `max_capacitance` of the \
                      pin (else the `default_max_capacitance` of the library) and the SDC \
                      `set_max_capacitance` limits that apply to it. The message gives the \
                      number of nets, and for the worst one the driver pin, the value in fF, \
                      the limit in fF and the source of the limit. Severity: warning.",
    },
    CodeInfo {
        code: DRC_FANOUT,
        summary: "fanout above the fanout limit",
        explanation: "The fanout load of a driver pin (the sum of the Liberty `fanout_load` of \
                      its sink pins, else `default_fanout_load`, else 1 for each) is above the \
                      limit of the pin: the tighter of the SDC `set_max_fanout` limits that \
                      apply to it and the Liberty `max_fanout` of the pin (else the \
                      `default_max_fanout` of the library). The message gives the number of \
                      nets, and for the worst one the driver pin, the value, the limit and the \
                      source of the limit. Severity: warning.",
    },
    CodeInfo {
        code: DRC_NO_FANOUT_LIMIT,
        summary: "driver pins with no fanout limit",
        explanation: "Some driver pins have no fanout limit: no `set_max_fanout` applies, and \
                      neither the pin nor the library gives `max_fanout` or \
                      `default_max_fanout`. They are not checked for fanout. The message gives \
                      the number of driver pins. Severity: note.",
    },
    CodeInfo {
        code: DRC_IDEAL_SKIPPED,
        summary: "nets of ideal networks are not checked",
        explanation: "A net with an ideal driver (`set_ideal_network`) has no wire and no \
                      slew, so no design rule is checked on it. The message gives the number \
                      of nets. Severity: note.",
    },
    CodeInfo {
        code: DRC_CONSTANT_SKIPPED,
        summary: "constant nets are not checked",
        explanation: "A net tied to 0 or 1, or driven by the output of a tie cell, does not \
                      switch and has no slew or arrival, so no design rule is checked on it. \
                      The message gives the number of nets. Severity: note.",
    },
    CodeInfo {
        code: DRC_CLOCK_SKIPPED,
        summary: "nets of the ideal clock network are not checked",
        explanation: "The clock network is ideal: a clock pin has the slew 0, and the check \
                      leaves its nets out unless `timing.drc` is asked for the clock nets. The \
                      message gives the number of nets. Severity: note.",
    },
    CodeInfo {
        code: DRC_ASSUMED_FANOUT_LOAD,
        summary: "sink terminals counted with a fanout load of 1",
        explanation: "The fanout of a driver is the sum of the `fanout_load` of its sinks. An \
                      output port, and an input pin whose library gives neither `fanout_load` \
                      nor `default_fanout_load`, has none: the check counts 1 for it, which is \
                      the timer's own choice. The message gives the number of such terminals \
                      on the drivers that have a fanout limit. Severity: note.",
    },
    CodeInfo {
        code: DRC_NO_SLEW,
        summary: "pins without a slew are not checked for transition",
        explanation: "A pin has a transition limit but no slew from any source, so its \
                      transition is not checked. The check takes a slew from every source, \
                      whether or not a launch reaches it (`TIM0719`); what is left is the \
                      output of a cell whose inputs are on nets with no driver or behind an \
                      arc the timer disables (a constant of `set_case_analysis`, a broken \
                      loop), or that has no arc for the slews at its inputs, an input port \
                      whose driving cell has no arc for an edge, and the pins they drive. The \
                      message gives the number of pins. Severity: note.",
    },
    CodeInfo {
        code: DRC_BUFFERED,
        summary: "a design-rule query on a timer with the buffered-net model",
        explanation: "`Timer::drc_ready` refuses a timer built with the buffered-net model \
                      (`timing.buffered = on`): the design-rule check exists to check real nets, \
                      and such a timer gives the nets the model selects the load and slew of \
                      buffers that do not exist. `timing.drc` and the stage `buffer` always build with \
                      the model off. Severity: error.",
    },
    CodeInfo {
        code: DRC_UNTIMED_SLEW,
        summary: "pins checked with a slew that no launch reaches",
        explanation: "The design-rule check takes the slew of a pin from every source, whether \
                      or not a launch reaches it: an input port without an input delay (its \
                      driving cell at the port load or its input transition), a register or \
                      latch whose clock or data pin has such a slew, and the pins they drive. \
                      Where such a slew meets the slew of the timer the larger one is checked. \
                      The arrivals of the timer do not use these slews, so its timing is the \
                      same. The message gives the number of pins checked with such a slew. \
                      Severity: note.",
    },
    CodeInfo {
        code: DRC_UNSETTLED,
        summary: "the untimed slews of the design-rule check did not settle",
        explanation: "The slews of the design-rule check from sources no launch reaches (`TIM0719`) \
                      pass the clock-to-output and data-to-output arcs of registers and latches \
                      in sweeps, one more for each register or latch whose input slew changed. \
                      The sweeps stop after the number of such arcs plus two; a loop of latches \
                      whose slews keep growing can reach that limit. The slews only grow from \
                      sweep to sweep, so the pins still changing, and the pins they drive, may \
                      have a slew below the settled one and a transition violation can be \
                      missed. The message gives the number of pins still to recompute. \
                      Severity: warning.",
    },
    CodeInfo {
        code: ESTIMATED_TIMING,
        summary: "timing through estimated macro views",
        explanation: "Some instances of the design have a master that is an abstract estimated \
                      view (the LEF property `sc_abstract`): a generated macro whose timing \
                      comes from a fitted model, not from characterisation. The slack of every \
                      path through them is a model estimate. The message gives the number of \
                      instances and the masters. Path reports list the estimated views on the \
                      path. Severity: note.",
    },
    CodeInfo {
        code: FEWER_PATHS,
        summary: "fewer paths than asked for",
        explanation: "A path query asked for more paths than the design has under the filters \
                      and the limit of paths per endpoint (`timing.paths_per_endpoint`, or \
                      the param `paths_per_endpoint` of `timing.report`). A path is the worst \
                      path of one launch \
                      tag and edge at an endpoint, or, with a through pin, at that pin. The \
                      message gives the number asked and the number found. Severity: note.",
    },
    CodeInfo {
        code: QUERY_NO_PIN,
        summary: "pin of a query not in the timing graph",
        explanation: "A timing query names a pin or port by its flat name, and the timing \
                      graph has no such pin. The message gives the name. Names are the flat \
                      names the netlist gives: instance path, `/`, pin name, or the port \
                      name. Severity: error.",
    },
    CodeInfo {
        code: QUERY_NO_CLOCK,
        summary: "clock of a query not defined",
        explanation: "A timing query names a clock, and the constraints define no clock with \
                      that name. The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: INCR_MISMATCH,
        summary: "incremental update differs from a full recompute",
        explanation: "With `timing.check_full` on, each incremental update is followed by a \
                      full recompute of the same design, and the two must agree bit for bit. \
                      The message names the first value that differs (a tag, or the arrival, \
                      required time or slew of a vertex for a tag and an edge, or the notes) \
                      and gives both values. This is a bug in the timer, not in the design; \
                      report it with the message and the edits that led to it. Severity: error.",
    },
    CodeInfo {
        code: CACHE_MISMATCH,
        summary: "cache entry differs from one computed from scratch",
        explanation: "With `timing.check_full` on, each incremental update is followed by a \
                      full recompute, and every cached arc model and arc delay and every net \
                      load and net wire model must equal the one computed from scratch. The \
                      message names the first arc or net that differs and gives both entries. \
                      The values all agree, so an entry was kept that an edit should have \
                      dropped. This is a bug in the timer; report it with the message. \
                      Severity: error.",
    },
    CodeInfo {
        code: GRAPH_MISMATCH,
        summary: "patched graph differs from a fresh build",
        explanation: "With `timing.check_full` on, each incremental update is followed by a \
                      fresh build of the same design, and the graph that topology edits \
                      patched in place must have the same vertices, levels, arcs in the \
                      same order and nets with the same driver and sinks in the same order, \
                      matched by their pins and names. The message names the first vertex \
                      or net that differs. This is a bug in the timer; report it with the \
                      message and the edits that led to it. Severity: error.",
    },
    CodeInfo {
        code: MOVE_NO_DATAPATH,
        summary: "datapath candidate cannot be evaluated",
        explanation: "A `SwapCandidate` move names a candidate of a datapath region. The timer \
                      reads candidates from a datapath source, and the design has none, so it \
                      cannot judge the move. The message names the region and the candidate. \
                      Commit the move and sync the timer instead. Severity: error.",
    },
    CodeInfo {
        code: MOVE_SHAPE,
        summary: "resize to a cell of another shape",
        explanation: "The cone of a `Resize` move shows the effect of a cell that times like \
                      the cell of the instance: the same pins, arcs and sequential kind, with \
                      other tables and capacitances. The new cell differs, so it changes the \
                      graph and no cone can show it. The message names the instance and both \
                      cells. Commit the resize and sync the timer, which patches or builds the \
                      graph again. Severity: error.",
    },
    CodeInfo {
        code: MOVE_UNUSABLE,
        summary: "move does not apply to the design",
        explanation: "A move names an instance, net, pin or cell the timer cannot use as its \
                      target. A `Resize` names an instance that is not in the design or has \
                      no pin of a library cell in the timing graph, or a cell that is not in \
                      the library. A `Buffer` names a net that is not in the timing graph, \
                      has no driver, is on the clock network or is constant; a pin that is \
                      not a sink of the net or is bidirectional, or no pin at all; or a cell \
                      that is not a plain buffer with one input, one output and one positive \
                      unate combinational arc. The message says which. Severity: error.",
    },
    CodeInfo {
        code: MOVE_TAGS,
        summary: "move changes the tags of a vertex",
        explanation: "The cone of a move computes a vertex again and finds other tags at it \
                      than the vertex holds, for example an arc that gains or loses its delay \
                      table. The tags of a vertex never move in a cone, so the effect of the \
                      move cannot be shown. The message names the vertex. Commit the move and \
                      sync the timer, which runs a full update. Severity: error.",
    },
    CodeInfo {
        code: RESOLUTION_KEPT,
        summary: "topology edits kept resolved constraints that changed",
        explanation: "A topology edit is patched into the graph, and the resolved constraints \
                      are kept when no object the edit adds or removes is found by a lookup of \
                      the constraints (a name of the object matches the pattern of the \
                      lookup, and the filter of its query holds on the object), no removed \
                      object is one a lookup returned or a query started from, no touched net \
                      is one a lookup returned or a query read, and no pin that moved or cell \
                      that was connected otherwise is one a query started from. The kept \
                      constraints are compared with the constraints resolved again on the \
                      patched graph: after each edit with `timing.check_full`, and once at the \
                      end of a step with `run.self_check`, when an edit of the step kept them. \
                      A table, the values or the diagnostics (code and message) of the walk of \
                      `set_case_analysis`, of the resolution or of the clock trace differ \
                      from the kept ones. The message names what differs. The log of the \
                      queries missed a dependence of the resolution on a name or on the \
                      connectivity. Severity: error.",
    },
    CodeInfo {
        code: DERIVED_MISMATCH,
        summary: "table derived from the resolved constraints is stale",
        explanation: "The timer derives from the resolved constraints the ranges of the input \
                      and output delays of each port, the flag of each endpoint that says \
                      whether it is timed, the notes the resolution made and the note of the \
                      endpoints with no capture clock. After the constraints were resolved \
                      again on the graph and found equal to the kept ones (`TIM0609`), the \
                      same functions derive them again and the result is compared with what \
                      the timer holds: with `timing.check_full` after each edit, and once at \
                      the end of a step with `run.self_check`. The message names the table \
                      that differs. A derived table was not brought up to date when the \
                      resolved constraints changed. This is a bug in the timer; report it \
                      with the message and the edits that led to it. Severity: error.",
    },
    CodeInfo {
        code: CLOCK_MISMATCH,
        summary: "clock times differ from a fresh build",
        explanation: "The latency and slew of a propagated clock at the pins of its network, \
                      the insertion delay of a generated clock, which clocks are propagated \
                      and what the clock pass found at each member are made by the clock \
                      pre-pass. With `timing.check_full` on, each incremental update is \
                      followed by a fresh build of the same design, and these tables must \
                      equal those of the fresh build bit for bit, entry by entry (matched by \
                      pin, clock and polarity). The message names the first entry that \
                      differs and gives both values. A clock time was kept that an edit of \
                      the clock network should have changed. This is a bug in the timer; \
                      report it with the message and the edits that led to it. Severity: \
                      error.",
    },
    CodeInfo {
        code: MOVE_PROPAGATED_CLOCK,
        summary: "move on the network of a propagated clock",
        explanation: "The cone of a move does not run the clock pre-pass, so it cannot give the \
                      effect of a move on a net that a member of the network of a propagated \
                      clock drives: a `Resize` of an instance with a pin on such a net (a clock \
                      buffer, or a register whose clock pin loads it) or a `Buffer` on such a \
                      net. Commit the move and read the timer instead. Nothing is changed. \
                      Severity: error.",
    },
    CodeInfo {
        code: MOVE_CLOCK_AS_DATA,
        summary: "move on the way of an ideal clock to a pin where it is data",
        explanation: "Where an ideal clock is used as data (`TIM0274`, or an output port) the \
                      clock pre-pass times the cells and nets from the source of the clock to \
                      that pin. The cone of a move does not run the pre-pass, so it cannot give \
                      the effect of a move on one of these nets: a `Resize` of an instance with \
                      a pin on the way (it drives such a net, the clock goes on behind it, or \
                      the clock is data there) or a `Buffer` on such a net. Commit the move and \
                      read the timer instead. Nothing is changed. A cell that only loads such a \
                      net, such as a register with its clock pin on it, is evaluated with the \
                      times of the clock as data held (`Delta::clock_held`). Severity: error.",
    },
    CodeInfo {
        code: EVAL_PLACEMENT,
        summary: "move evaluated at a placement the timer is not at",
        explanation: "With a wire model (`timing.wire = steiner`), `Timer::evaluate` builds the wire models of the nets a move touches at the \
                      positions of the placement it is given and reads every other net as the \
                      timer holds it, which is at the placement of its last build or sync. A \
                      placement of another ID or version would mix two placements in one \
                      answer. The message names both. Sync the timer with the placement first. \
                      Severity: error.",
    },
    CodeInfo {
        code: IO_LATENCY_VIRTUAL,
        summary: "latency of a virtual clock overwritten by the median latency",
        explanation: "`timing.set_io_latency` set the network latency of a virtual clock (a \
                      clock with no source objects that an I/O delay refers to) to the median \
                      latency of the register clock pins of a real clock. The message gives \
                      the old value (or none), the new value, the number of pins and the real \
                      clock. The median rule is a decision of ours, not a published default. \
                      Remove the command to keep the latency of the constraints. Severity: \
                      note.",
    },
    CodeInfo {
        code: IO_LATENCY_REAL,
        summary: "latency of a real clock at ports replaced by the median latency",
        explanation: "`timing.set_io_latency` set the latency of a real clock at ports to the \
                      median latency of its register clock pins, and the constraints (a \
                      `set_clock_latency` on the clock) or an earlier run had given it \
                      another one. The message gives both values and the number of pins. \
                      Severity: note.",
    },
    CodeInfo {
        code: QUERY_PAGE_LIMIT,
        summary: "a page of paths is above the limit",
        explanation: "`timing.paths` was asked for a page (`skip` above 0, `points` false or `detail` true) of more than 1000 paths. Ask for at most 1000 paths and walk on with `skip`. Severity: error.",
    },
    CodeInfo {
        code: QUERY_PINS_LIMIT,
        summary: "a list of pins is above the limit",
        explanation: "`timing.clock_latency` was asked for more pins than a served view allows (1000): a list `pins` that long, or `network` without `pins` on a clock network with more pins. Ask for at most 1000 pins and walk on with the next list. Severity: error.",
    },
    CodeInfo {
        code: QUERY_IDEAL_CLOCK,
        summary: "the clock of the pins asked for is ideal",
        explanation: "`timing.clock_latency` found a clock that is not propagated at a pin asked for: its latency is the latency of the constraints, the same for every pin, and `network` has no entry for a pin that no propagated clock reaches. Set the clock propagated (`set_propagated_clock`, or `timing.clocks = propagated`; `siliconcraft serve --set timing.clocks=propagated` for a served view). Severity: note.",
    },
    CodeInfo {
        code: QUERY_WALK_LIMIT,
        summary: "a path query walks too far",
        explanation: "`timing.paths` was asked to skip more than 1000000 paths. The paths before the first row are walked, not stored, so the offset is limited. Narrow the request with `through`, `endpoint`, `clock` or a slack range. Severity: error.",
    },
    CodeInfo {
        code: QUERY_SCAN_LIMIT,
        summary: "a path query scans too far",
        explanation: "`timing.paths` was asked to scan more paths for `from` than the limit of the server it runs on. Ask for a smaller `scan`, or narrow the request with `through`, `endpoint` or `clock`. Severity: error.",
    },
    CodeInfo {
        code: IO_LATENCY_NONE,
        summary: "no propagated clock at a register pin, no latency at ports set",
        explanation: "`timing.set_io_latency` found no real clock that is propagated at a \
                      register clock pin, which is the case before clock tree synthesis, so \
                      it changed nothing. Run it after `cts.build` with the clocks propagated \
                      (`timing.clocks = propagated`, or `set_propagated_clock`). Severity: \
                      note.",
    },
    CodeInfo {
        code: CELL_NOT_IN_CORNER,
        summary: "an instance is of a cell that a corner lacks",
        explanation: "A scenario times a corner whose libraries do not have a cell that an instance of the design is of, so the cell is not usable in that corner. The timer is not built. The message names the instance, the cell and the corner. Add the cell to the corner, or use another cell. Severity: error.",
    },
    CodeInfo {
        code: IMPLICIT_SCENARIO_MODE,
        summary: "no scenario is declared and the constraints have no default mode",
        explanation: "No scenario is declared, so the timer times one scenario in the mode `default`, but the constraint files are in other modes only. The timer is not built. The message names the modes. Declare the scenarios, or read one constraint file without a mode. Severity: error.",
    },
    CodeInfo {
        code: SCENARIO_MODES,
        summary: "scenarios in more than one mode",
        explanation: "The scenarios of the design are in more than one mode. One timer times the scenarios of one mode and any number of corners; case analysis and the constants it gives belong to a mode and the graph is shared. The timer is not built. The message names the scenarios and their modes. Severity: error.",
    },
    CodeInfo {
        code: CORNER_LAYOUT,
        summary: "a cell has other pins or arcs in a corner than in the first corner",
        explanation: "A cell of a corner has pins (by name) or arcs (by pin names, kind, sense and `when` condition) that the same cell of corner 0 does not have, or the other way round. A different order is fine: the timer numbers pins and arcs by corner 0 and packs the other corners by name in that numbering. The message names the corner, the cell and whether pins or arcs differ. Severity: error.",
    },
    CodeInfo {
        code: CORNER_OPTION,
        summary: "a timing option does not work with more than one corner",
        explanation: "The wire model (`timing.wire = steiner`), the stored parasitics (the design has some in the RC corner of a corner a scenario times), the buffered-net model or the gain delay calculation was asked for while the scenarios time more than one corner. Their data is made from one library and is not made for each corner. The timer is not built. The message names the option. Severity: error.",
    },
    CodeInfo {
        code: MOVE_CELL_NOT_IN_CORNER,
        summary: "a move to a cell that a corner lacks",
        explanation: "A move evaluated by `Timer::evaluate` (a resize, or a buffer cell) names a cell that the library of a corner of one of the scenarios does not have. The move is not evaluated in any scenario, because a scenario would answer from a corner that has the cell and a later sync would fail with `TIM0801`. The message names the cell, the corner and the move. Use a cell that every corner has. Severity: error.",
    },
    CodeInfo {
        code: SDF_CORNER_UNKNOWN,
        summary: "an SDF corner is not a corner of the timer",
        explanation: "A corner named for the minimum, typical or maximum values of the SDF file is not the corner of any scenario of the timer. The message names the corner and the corners the timer has. Name one of them. Severity: error.",
    },
    CodeInfo {
        code: SDF_CORNERS_DEFAULT,
        summary: "an SDF file with fewer than three corners",
        explanation: "Fewer than three corners were named for the SDF file. With none named, all values are single values of the corner of the first scenario; with one named, single values of that corner; with two, the third place of every value triple is empty. The message names the corners and what is written. Severity: note.",
    },
    CodeInfo {
        code: SDF_OPTION,
        summary: "an SDF option outside its list",
        explanation: "The divider of the SDF file is not `/` or `.`, or its time scale is not 1, 10 or 100 ps or 1 ns. The message names the option and its value. Severity: error.",
    },
    CodeInfo {
        code: SDF_MODE,
        summary: "the timer is of another mode than the SDF file is asked for",
        explanation: "The mode asked for the SDF file is not the mode of the scenarios of the timer. A timer times one mode; build it for the mode. The message names both modes. Severity: error.",
    },
    CodeInfo {
        code: SDF_NET_SOURCE,
        summary: "where the SDF interconnect delays come from",
        explanation: "The interconnect delays of the SDF file are the net delays of the timer. The message says whether they come from stored (extracted) parasitics, from the wire estimate, or are zero because the timer has no wire model, with the number of nets of each origin. Severity: note.",
    },
    CodeInfo {
        code: SDF_NO_FORM,
        summary: "a library arc with no SDF form",
        explanation: "A library arc is of a kind the written subset of SDF has no construct for: a three-state enable or disable arc (SDF names six transitions, the library two) or a non-sequential setup or hold arc. The arc is left out, so a simulator keeps the value of its cell model. The message counts the arcs and names the first by cell and arc. Severity: warning.",
    },
    CodeInfo {
        code: SDF_WHEN,
        summary: "a `when` condition that is not an SDF condition",
        explanation: "The `when` condition of a delay arc without an `sdf_cond` cannot be turned into an SDF condition: it is not a Liberty Boolean expression, or the result is not in the SDF condition grammar. The arc is left out, because an unconditional path delay would annotate every conditional path of the cell model. Give the arc an `sdf_cond`. The message counts the arcs and names the first by cell and arc. Severity: warning.",
    },
    CodeInfo {
        code: SDF_COND_UNWRITABLE,
        summary: "an SDF condition of the library that cannot be written",
        explanation: "An `sdf_cond` of a delay arc, or an `sdf_cond_start` or `sdf_cond_end` of a timing check or a pulse width or period group, is not in the SDF condition grammar (a timing check condition is `node`, `~node`, `!node` or `node == constant`). The arc or check is left out. The message counts them and names the first by cell and arc. Severity: warning.",
    },
    CodeInfo {
        code: SDF_CHECK_COND,
        summary: "a timing check condition without a start or end condition",
        explanation: "A timing check arc, or a pulse width or period group, has a `when` or an `sdf_cond` but no `sdf_cond_start` or `sdf_cond_end` that says which event the condition belongs to. An unconditional check would annotate every conditional check of the cell model, so the check is left out. The message counts them and names the first by cell and arc. Severity: warning.",
    },
    CodeInfo {
        code: SDF_LIMIT,
        summary: "timing check limits that SDF cannot hold",
        explanation: "A SETUP, HOLD, RECOVERY, REMOVAL, WIDTH or PERIOD limit is negative, or the setup and hold limits (the recovery and removal limits) of a SETUPHOLD (RECREM) add up to zero or less in a corner; SDF allows neither (IEEE 1497-2001 5.5.3 to 5.5.9). The check is left out. The message counts the checks and names the first by cell and arc. Severity: warning.",
    },
    CodeInfo {
        code: SDF_UNTIMED,
        summary: "delays, checks or interconnects with no timer value",
        explanation: "The timer has no value for a delay arc, a timing check or an interconnect: its pins are not connected, its arc is disabled or inside an ideal clock network, or no signal or slew reaches its input. It is left out of the SDF file, so a simulator keeps the value of its cell model. The message counts them by kind and names the first by instance and arc. Severity: note.",
    },
    CodeInfo {
        code: SDF_CORNER_DIFFERS,
        summary: "pulse width data that differs between corners",
        explanation: "The `min_pulse_width` or `minimum_period` groups of a pin are not the same groups in a corner of the SDF file as in the first corner (another count, `when` or `sdf_cond`). The value of that corner is left empty. The message counts them and names the first by cell and pin. Severity: warning.",
    },
    CodeInfo {
        code: SDF_EDGES_DEFAULT,
        summary: "a clock-to-output arc without `sdf_edges` keeps its clock edge",
        explanation: "A clock-to-output arc has no `sdf_edges`. The Liberty reference gives `noedge` as the default, which writes the `IOPATH` without an edge. The SDF file keeps the clock edge of the arc instead (`posedge` or `negedge` on the clock port): a path without an edge annotates every specify path between the two pins (IEEE Std 1497-2001 5.4.6, IEEE Std 1800-2023 32.4.1), so a cell with a rising and a falling clock arc between the same pins would get the delay of the one written last on both. Write `sdf_edges : noedge` to drop the edge. The message counts the arcs and names the first by cell and arc. Severity: note.",
    },
    CodeInfo {
        code: SDF_EDGES_CLASH,
        summary: "two clock-to-output paths written without an edge on one pin pair",
        explanation: "Two clock-to-output arcs of one cell, between the same two pins and with the same condition, both have `sdf_edges : noedge` (or `end_edge`), so both are written as an `IOPATH` without an edge. Such a path annotates every specify path between the pins, so the one written later replaces the delay of the first (IEEE Std 1497-2001 5.4.6; IEEE Std 1800-2023 32.4.1). Both are written; the first is lost in a simulator. The message counts the pairs and names the first by cell and the two arcs. Severity: warning.",
    },
    CodeInfo {
        code: SDF_EDGE_UNUSED,
        summary: "a start edge on an arc without a clock edge",
        explanation: "An arc whose `sdf_edges` is `start_edge` or `both_edges` is not a clock-to-output arc (it is combinational, a clear or a preset), so it has no clock edge to write. The path is written without an edge and annotates both input edges of the cell model. The message counts the arcs and names the first by cell and arc. Severity: warning.",
    },
    CodeInfo {
        code: SCENARIO_NO_MODE,
        summary: "no scenario in the mode asked for",
        explanation: "A timer was asked for the scenarios of one mode and the design has none in it: no declared scenario is in that mode, or the constraints have no such mode. The message names the mode and the modes of the scenarios. Name a mode the design has. Severity: error.",
    },
    CodeInfo {
        code: SDF_SELF_NET,
        summary: "an interconnect with the same pin at both ends",
        explanation: "The timer has a net delay from a pin to itself, which happens for a bidirectional pin split into a driver and a sink. SDF has no such interconnect, so it is left out. The message counts them and names the first. Severity: warning.",
    },
    CodeInfo {
        code: NET_NOT_TIMED,
        summary: "a net the timed netlist lacks",
        explanation: "A query of the timer view (`Timing::boundary`, `Timing::net_slack` through a literal table) names a net that is not alive in the netlist the timer holds. The caller read the net from another state of the design than the timer is at. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_PIN_NOT_PORT,
        summary: "a pin of a block instance is not a port of the block",
        explanation: "The timer keeps an instance of a block (`design.block`) as one cell with no arcs, and a pin of the instance has a name and bit that the module of the block has no port for. The timer cannot place such a pin in the graph. The message names the pin and the block. Correct the netlist. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_PORT_BITS,
        summary: "a block has more port bits than the timer can number",
        explanation: "The timer keeps an instance of a block (`design.block`) as one cell with one pin for each port bit of the block, and numbers the pins of a cell in 15 bits (32767 at most, the top bit marks a driver pin). The module of the block has more port bits. The message names the block. Split the block into smaller blocks. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_PORT_NO_LOAD,
        summary: "block input pins add no load to their nets",
        explanation: "The timer keeps an instance of a block (`design.block`) as one cell with no arcs, and the cell has no pin capacitance: the input pins of the block add no load to the nets they are on, so the delay of the driver of such a net is optimistic. The message counts the pins. Severity: note.",
    },
    CodeInfo {
        code: BOUNDARY_NO_CONTEXT,
        summary: "block ports with no context",
        explanation: "The times at the ports of a block are exchanged between the timer of the top and the timer of the block (`Timer::cut_boundary`, `Timer::port_boundary`). A port that no tag reaches has no arrival at an input or no required time at an output on the side that was read: the other side leaves the port untimed, as flat timing leaves a path with no launch or no capture untimed. No value is invented. The message counts the ports. Severity: note.",
    },
    CodeInfo {
        code: BOUNDARY_PROPAGATED,
        summary: "boundary seeds with a propagated clock",
        explanation: "Boundary seeds copy the arrival and required times of the tags of one timer onto the pins of another. They are defined for ideal clocks only: the latency of a propagated clock differs between a top and a block timed alone. The timer has a propagated clock (`set_propagated_clock` or `timing.clocks`). Time the exchange with ideal clocks. Severity: error.",
    },
    CodeInfo {
        code: BOUNDARY_CLOCKS,
        summary: "the clock tables of a boundary exchange differ",
        explanation: "The tags of the exchanged times name a clock by its index in the clock table, so both timers must have the same table: the same clocks (name, period and edges) in the same order. The message names the first index where they differ. Declare the clocks of the top in the constraints of the block. Severity: error.",
    },
    CodeInfo {
        code: BOUNDARY_LUMPED,
        summary: "boundary seeds that the wire model of the timer cannot read",
        explanation: "The load that comes from the other side of a boundary exchange is a pin capacitance at a cut pin of the top, which a wire model reads when it is placed at that pin. A timer with a wire model (`timing.wire = steiner`) reads the seeds of a top with cut blocks only when every cut pin has a location (`PlacementView::block_pin`); it does not read the seeds of a timer rooted at a block, a buffered-net model never reads them, and stored parasitics of the RC corner are read whatever the wire knob. The message names the case. Time the exchange with `timing.wire = none` and no buffered-net model, or give every cut pin a location. Severity: error.",
    },
    CodeInfo {
        code: BOUNDARY_EXC_TAGS,
        summary: "a timing exception reaches a path that crosses a block boundary",
        explanation: "Each timer numbers the exception states of its tags (a path in the `-from` or `-through` list of a false path, a multicycle or a maximum delay), so a tag with an exception state cannot be copied to another timer, and leaving the path out would hide its violations. The exchange is refused. The message names the first port and counts the tags. Give the exception no `-from` or `-through` list that a path across the boundary meets, or time the block flat. Severity: error.",
    },
    CodeInfo {
        code: BOUNDARY_OPEN,
        summary: "the exchange of block port times did not settle",
        explanation: "The exchange of the times at the ports of the blocks (`boundary::exchange`) repeats until a round leaves them unchanged, at most a fixed number of rounds. The last round still changed the times of the ports the message counts, so the slacks of the last round may be more optimistic than a settled exchange gives, and no result is returned. Time the block with a simpler context, or give the exchange more rounds (`boundary::exchange_rounds`). Severity: error.",
    },
    CodeInfo {
        code: BLOCK_CLOCK_INVERTED,
        summary: "a clock reaches a port of a block inverted",
        explanation: "The constraints of a block are made from those of its top (`boundary::block_constraints`): each clock of the top is declared again on the clock ports of the block that its network reaches. A clock that reaches a port through an inverter, or in both senses, would need another waveform in the block, and the two sides would then have clock tables that differ (`TIM0830`) and tags that mean other edges. The message names the port and the clock. Time the block with the copies of its instances, or keep the inverter inside the block. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_CLOCK_INSIDE,
        summary: "a clock is defined on a pin of a block",
        explanation: "A clock of the top is created on a pin of an instance of the block, or is generated from a source pin on one. The top is timed without the contents of its blocks, so the clock has no network of its own on the outside, and the constraints of the block cannot say where it starts. The message names the clock and the pin. Define the clock at a port of the top, or time the block with the copies of its instances. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_NAMES_INSIDE,
        summary: "a command names a pin or a cell of a block",
        explanation: "A command of the top names a pin of an instance of the block, a cell or a net below it, or an exception goes from, through or to such a pin or cell. Those objects belong to the timer of the block and not to the top, which has no contents of the block, so the constraints of the block cannot be made from the commands of the top. The message names the command and the object. Move the command to the block, or time the block with the copies of its instances. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_PORT_CLOCKS,
        summary: "a port of a block is reached by two clocks",
        explanation: "A clock port of the block gets two different clocks, in one instance or in two. A timer rooted at the block has one clock on a port, so the constraints of the block cannot be made. The message names the port and the two clocks. Give each instance of the block the same clock at the port, or time the block with the copies of its instances. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_PIN_CLOCK_CMD,
        summary: "a latency or an uncertainty is set on a pin of a block",
        explanation: "A `set_clock_latency` or `set_clock_uncertainty` of the top names a pin or a port-level object that is a pin of an instance of the block. Such a value is local to one instance and cannot be moved to the clock ports of the block, which all instances share. The message names the pin. Set the value on the clock, or time the block with the copies of its instances. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_CLOCK_INEXACT,
        summary: "a generated clock has no exact period",
        explanation: "A generated clock of the top reaches the block, which has no source for it, so the constraints of the block declare it with its resolved period and edges. A `create_clock` counts in whole femtoseconds, so a period or an edge that is not (a division by 3, say) would give the block a clock table that differs from the top (`TIM0830`). The message names the clock and the value. Time the block with the copies of its instances, or give the generated clock an exact period. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_CLOCK_AS_DATA,
        summary: "a clock reaches a port of a block through logic read as data",
        explanation: "A clock of the top ends at a gate input and starts again as data there, because the gate leads to no clock pin of the top (the cut pin of the block has no cell arc), but the gate output reaches a port of the block. The block would have no clock at that port, and its registers would be timed with no clock. The message names the port and the pin where the clock turns into data. Time the block with the copies of its instances, or put the gate inside the block. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_NAME_SCAN,
        summary: "the search for commands that name a block ran out of steps",
        explanation: "Finding the commands of the top that name a pin of an instance of the block, or an object below one, matches their patterns against the names of the pins within a step budget. The budget ran out, so a command might name the block without being seen. The message names the pattern. Use a simpler pattern, or time the block with the copies of its instances. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_CONSTANT_FREE,
        summary: "port bits of a block that are constant in some instance are timed as free inputs",
        explanation: "A block is made once for all its instances, so a constant at one of its ports can be given to it (`set_case_analysis`) only when every instance holds the same constant as a case value or a tie. A port bit that is constant in some instance but not in the same way in all of them (the instances differ, or the constant comes from logic) is left as an ordinary input of the block. The block keeps the paths that a constant would cut, so its timing is equal to the flat design or pessimistic, never optimistic. The message gives the number of such port bits. Severity: note.",
    },
    CodeInfo {
        code: STEP_MODEL_FIXES,
        summary: "a step is given a knob that its timing model fixes",
        explanation: "The step times with a named model (`m1`, the gain regime of the timer), and the model fixes some knobs: `timing.buffered` at off, `timing.delay_calc` at gain and `timing.wire` at none, and for the remap of the critical region also `map.gain` at `timing.gain_target` and `map.fanout_term` at true. The knob was given another value for the step; the model's value is used and the given value is not. The message names the model, the knob, the value it is fixed at and the given value. Leave the knob out, or set it to the value of the model. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_registered_once_and_end_with_severity() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(
                name.starts_with("TIM") || name == "APP1426" || name == "APP1439",
                "{name}"
            );
            assert!(seen.insert(name.to_owned()), "duplicate {name}");
            assert!(!c.summary.is_empty(), "{name}");
            let last = c.explanation.rsplit(". ").next().unwrap_or_default();
            let sev = match c.severity() {
                craft_api::diag::Severity::Error => "error",
                craft_api::diag::Severity::Warning => "warning",
                craft_api::diag::Severity::Note => "note",
            };
            assert_eq!(last, format!("Severity: {sev}."), "{name}");
            assert_eq!(c.explanation.matches("Severity:").count(), 1, "{name}");
        }
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            [
                "APP1426", "APP1439", "TIM0001", "TIM0003", "TIM0102", "TIM0103", "TIM0104",
                "TIM0105", "TIM0106", "TIM0107", "TIM0108", "TIM0109", "TIM0110", "TIM0111",
                "TIM0112", "TIM0113", "TIM0114", "TIM0201", "TIM0202", "TIM0204", "TIM0205",
                "TIM0207", "TIM0208", "TIM0209", "TIM0210", "TIM0211", "TIM0212", "TIM0213",
                "TIM0214", "TIM0215", "TIM0216", "TIM0217", "TIM0218", "TIM0219", "TIM0220",
                "TIM0221", "TIM0222", "TIM0223", "TIM0224", "TIM0225", "TIM0226", "TIM0227",
                "TIM0228", "TIM0229", "TIM0230", "TIM0231", "TIM0232", "TIM0233", "TIM0234",
                "TIM0235", "TIM0236", "TIM0237", "TIM0238", "TIM0239", "TIM0240", "TIM0241",
                "TIM0242", "TIM0243", "TIM0244", "TIM0245", "TIM0251", "TIM0252", "TIM0253",
                "TIM0254", "TIM0255", "TIM0256", "TIM0257", "TIM0258", "TIM0270", "TIM0271",
                "TIM0272", "TIM0273", "TIM0274", "TIM0275", "TIM0276", "TIM0277", "TIM0278",
                "TIM0279", "TIM0280", "TIM0281", "TIM0282", "TIM0283", "TIM0284", "TIM0285",
                "TIM0286", "TIM0287", "TIM0288", "TIM0289", "TIM0290", "TIM0302", "TIM0304",
                "TIM0305", "TIM0306", "TIM0307", "TIM0308", "TIM0401", "TIM0403", "TIM0404",
                "TIM0405", "TIM0406", "TIM0407", "TIM0408", "TIM0409", "TIM0410", "TIM0411",
                "TIM0413", "TIM0414", "TIM0415", "TIM0416", "TIM0417", "TIM0418", "TIM0419",
                "TIM0420", "TIM0421", "TIM0422", "TIM0423", "TIM0424", "TIM0425", "TIM0426",
                "TIM0427", "TIM0428", "TIM0429", "TIM0430", "TIM0431", "TIM0432", "TIM0434",
                "TIM0435", "TIM0436", "TIM0437", "TIM0438", "TIM0439", "TIM0440", "TIM0441",
                "TIM0442", "TIM0443", "TIM0448", "TIM0449", "TIM0450", "TIM0451", "TIM0452",
                "TIM0453", "TIM0454", "TIM0455", "TIM0456", "TIM0457", "TIM0458", "TIM0459",
                "TIM0460", "TIM0461", "TIM0462", "TIM0463", "TIM0501", "TIM0503", "TIM0504",
                "TIM0505", "TIM0506", "TIM0507", "TIM0508", "TIM0509", "TIM0510", "TIM0511",
                "TIM0512", "TIM0513", "TIM0514", "TIM0515", "TIM0516", "TIM0601", "TIM0602",
                "TIM0603", "TIM0604", "TIM0605", "TIM0606", "TIM0607", "TIM0609", "TIM0610",
                "TIM0611", "TIM0612", "TIM0613", "TIM0614", "TIM0615", "TIM0701", "TIM0702",
                "TIM0703", "TIM0704", "TIM0705", "TIM0706", "TIM0707", "TIM0708", "TIM0709",
                "TIM0710", "TIM0711", "TIM0712", "TIM0713", "TIM0714", "TIM0715", "TIM0716",
                "TIM0719", "TIM0720", "TIM0721", "TIM0722", "TIM0723", "TIM0724", "TIM0725",
                "TIM0726", "TIM0727", "TIM0728", "TIM0729", "TIM0801", "TIM0802", "TIM0803",
                "TIM0804", "TIM0805", "TIM0806", "TIM0807", "TIM0808", "TIM0809", "TIM0810",
                "TIM0811", "TIM0812", "TIM0813", "TIM0814", "TIM0815", "TIM0816", "TIM0817",
                "TIM0818", "TIM0819", "TIM0820", "TIM0821", "TIM0822", "TIM0823", "TIM0824",
                "TIM0825", "TIM0826", "TIM0827", "TIM0828", "TIM0829", "TIM0830", "TIM0832",
                "TIM0833", "TIM0835", "TIM0836", "TIM0837", "TIM0838", "TIM0839", "TIM0840",
                "TIM0841", "TIM0843", "TIM0844", "TIM0845"
            ]
        );
    }
}
