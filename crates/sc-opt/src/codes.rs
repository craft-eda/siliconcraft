//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A step is given a knob that its timing model fixes.
pub const STEP_MODEL_FIXES: Code = Code::note("APP1439");
/// The stage `datapath` could not map or time a candidate adder alone.
pub const ADDER_TRUTH_FAILED: Code = Code::error("APP1450");
/// A repeater cell left out of the buffered-net model.
pub const BUFFERED_CELL_DROPPED: Code = Code::note("APP1213");
/// The buffer list has no usable buffer.
pub const NO_BUFFER: Code = Code::error("OPT0001");
/// An `opt.buffers` entry is not a library cell.
pub const NOT_A_CELL: Code = Code::error("OPT0002");
/// The design is not uniquified.
pub const NOT_UNIQUIFIED: Code = Code::error("OPT0003");
/// The self-check of an edit failed.
pub const SELF_CHECK: Code = Code::error("OPT0004");
/// An `opt.buffers` entry is not a buffer by function.
pub const NOT_A_BUFFER: Code = Code::error("OPT0020");

/// The edit plan is malformed.
pub const BAD_PLAN: Code = Code::error("OPT0025");
/// The names of a module were not scanned before an edit.
pub const NOT_SCANNED: Code = Code::error("OPT0026");
/// A plan puts a cell in as a buffer that is not one.
pub const PLAN_NOT_A_BUFFER: Code = Code::error("OPT0027");
/// A transition violation is left after the repair.
pub const LEFT_TRANSITION: Code = Code::warning("OPT0006");
/// A capacitance violation is left after the repair.
pub const LEFT_CAPACITANCE: Code = Code::warning("OPT0007");
/// A fanout violation is left after the repair.
pub const LEFT_FANOUT: Code = Code::warning("OPT0008");
/// The repair stopped at the round limit.
pub const ROUND_LIMIT: Code = Code::warning("OPT0009");
/// The repair stopped: a round made no change.
pub const NO_MOVE: Code = Code::note("OPT0019");
/// A net got a buffer tree.
pub const BUFFERED: Code = Code::note("OPT0005");
/// A net was skipped: it is driven from the clock network.
pub const SKIP_CLOCK: Code = Code::note("OPT0010");
/// A net was skipped: it is in an ideal network.
pub const SKIP_IDEAL: Code = Code::note("OPT0011");
/// A net was skipped: its driver is fixed.
pub const SKIP_FIXED: Code = Code::note("OPT0012");
/// A net was skipped: it has more than one driver.
pub const SKIP_MULTI: Code = Code::note("OPT0013");
/// Mode `drc` builds no trees.
pub const MODE_DRC: Code = Code::note("OPT0014");
/// Logical topology: sinks are taken at the driver.
pub const LOGICAL: Code = Code::note("OPT0015");
/// A sink is too large for any buffer.
pub const LARGE_SINK: Code = Code::warning("OPT0016");
/// A net is above `opt.buffer.dp_sinks`.
pub const DP_SINKS: Code = Code::note("OPT0017");
/// The dynamic program found no solution within the limits.
pub const DP_FALLBACK: Code = Code::note("OPT0031");
/// A level did not reduce the terminals.
pub const NO_PROGRESS: Code = Code::warning("OPT0018");
/// A net was skipped: its driver is three-state.
pub const SKIP_TRISTATE: Code = Code::note("OPT0021");
/// A net was skipped: it is constant.
pub const SKIP_CONSTANT: Code = Code::note("OPT0022");
/// A net was skipped: a segment is in a guarded module.
pub const SKIP_GUARDED: Code = Code::note("OPT0023");
/// Fixed port boundaries exceed one stage.
pub const FIXED_PORTS: Code = Code::warning("OPT0024");
/// A net was skipped: no driver, a bidirectional terminal or out of the hierarchy.
pub const SKIP_SHAPE: Code = Code::note("OPT0028");

/// A port was punched: one new port takes the fixed port boundaries of a net.
pub const PUNCHED: Code = Code::note("OPT0032");
/// Drivers are left with a load above the gain range of their fit.
pub const LEFT_GAIN: Code = Code::warning("OPT0033");
/// A net left with a violation has no move left in the repair.
pub const LEFT_NO_MOVE: Code = Code::note("OPT0034");
/// An input port drives its net through a new buffer at the port.
pub const PORT_BUFFER: Code = Code::note("OPT0035");
/// The trial placement file is asked for with the logical topology.
pub const TRIAL_DEF_LOGICAL: Code = Code::error("OPT0036");
/// The trial placement file is asked for on a design with a floorplan or placement.
pub const TRIAL_DEF_PLACED: Code = Code::error("OPT0037");
/// A cell of the trial placement file has no trial place.
pub const TRIAL_DEF_UNPLACED: Code = Code::error("OPT0038");
/// `opt.buffer_trees` on a design with a cell that has no place.
pub const NO_COMMITTED_PLACEMENT: Code = Code::error("OPT0071");
/// `opt.buffer_trees` with `opt.buffer.mode = drc`.
pub const TREES_MODE_DRC: Code = Code::error("OPT0072");
/// `opt.buffer_trees` on a design with a connected top port that has no placed I/O pin.
pub const NO_IO_PLACE: Code = Code::error("OPT0073");
/// Trees of inserted buffers that the removal keeps, by reason.
pub const KEPT_TREES: Code = Code::note("OPT0039");
/// The independent check of a removal failed.
pub const REMOVAL_CHECK: Code = Code::error("OPT0040");
/// The independent check of a removal of every buffer (`scope = "all"`) failed.
pub const REMOVAL_CHECK_ALL: Code = Code::error("OPT0094");
/// The design has no inserted buffer.
pub const NO_INSERTED: Code = Code::note("OPT0041");
/// `opt.repair_design` does not read `opt.buffer.topology`.
pub const TOPOLOGY_UNUSED: Code = Code::note("OPT0042");
/// The recovery of `opt.repair_design` could not undo a try.
pub const RECOVER_UNDO: Code = Code::error("OPT0043");
/// How far the cells `opt.repair_design` inserted or resized moved to free sites.
pub const CHANGED_MOVES: Code = Code::note("OPT0044");
/// The load behind a pin that leads into a child module is too large for any buffer.
pub const LARGE_EXPOSURE: Code = Code::warning("OPT0045");
// `OPT0046`, `OPT0047`, `OPT0049` and `OPT0050` (the round limit, a round undone for setup, no
// move and patience of the first loop of `opt.repair_timing`, one whole round at a time) are
// retired and never reused: the passes of the one-endpoint loop have `OPT0110` to `OPT0115`.
// `OPT0048` (a round undone because the hold figures got worse) is retired and never reused:
// hold is judged per endpoint now, `OPT0058`.
// `OPT0051` (the placement of the changed cells at the end of the setup repair made a setup
// figure worse than at the start), `OPT0054` (its cost against the end of the rounds), `OPT0059`
// (it harmed hold endpoints) and `OPT0060` (a prefix of the kept rounds stayed) are retired and
// never reused: each pass of the setup repair places its own cells and is judged on them.
/// `opt.repair_timing` could not undo a round.
pub const TIMING_UNDO: Code = Code::error("OPT0052");
/// Resizes of `opt.repair_timing` taken back because the cell had to move too far.
pub const RESIZES_REVERTED: Code = Code::note("OPT0053");
// `OPT0055` (the placement made the hold figures worse than at the start) is retired and
// never reused: hold is judged per endpoint now, `OPT0059`.
/// The window placement of the changed cells was not legal; they were placed with only the
/// changed cells.
pub const WINDOW_RESULT_ILLEGAL: Code = Code::note("OPT0056");
/// The placement after the resizes were taken back is not legal.
pub const TAKE_BACK_ILLEGAL: Code = Code::error("OPT0057");
/// The placement after the passes of `opt.repair_timing` that placed their cells is not legal.
pub const PASS_PLACEMENT_ILLEGAL: Code = Code::error("OPT0117");
/// A pass of `opt.repair_timing` was undone: its placement moved a resized cell too far.
pub const PASS_MOVE_TOO_FAR: Code = Code::note("OPT0118");
/// The design is not legal at the start of `opt.repair_timing`: the passes place their cells
/// with no other cell moving.
pub const PASS_START_ILLEGAL: Code = Code::note("OPT0119");
/// A round of `opt.repair_timing` was undone: hold endpoints got worse than at the start.
pub const ROUND_HOLD_ENDPOINTS: Code = Code::note("OPT0058");
/// A round of the hold repair was undone: setup endpoints got worse than at the start.
pub const HOLD_ROUND_SETUP: Code = Code::note("OPT0061");
/// A round of the hold repair was undone: the hold figures did not improve strictly.
pub const HOLD_ROUND_NO_GAIN: Code = Code::note("OPT0062");
/// `opt.repair_timing` stopped at `passes` with setup violations left.
pub const PASS_LIMIT: Code = Code::warning("OPT0110");
/// A batch of moves of the total phase of `opt.repair_timing` was undone.
pub const BATCH_UNDONE: Code = Code::note("OPT0111");
/// The total phase of `opt.repair_timing` found no move.
pub const TOTAL_NO_MOVE: Code = Code::note("OPT0112");
/// The worst-slack phase of `opt.repair_timing` ended.
pub const WNS_PHASE_END: Code = Code::note("OPT0113");
/// The total phase of `opt.repair_timing` stopped after `total_patience` kept batches without a gain.
pub const TOTAL_PATIENCE: Code = Code::note("OPT0114");
/// An endpoint of the worst-slack phase of `opt.repair_timing` was given up.
pub const ENDPOINT_GIVEN_UP: Code = Code::note("OPT0115");
/// A cycle of `opt.repair_timing` gained and another one starts.
pub const CYCLE_RESTART: Code = Code::note("OPT0120");
/// The hold repair found no move.
pub const HOLD_NO_MOVE: Code = Code::note("OPT0063");
/// The hold repair stopped at its round limit with hold violations left.
pub const HOLD_ROUND_LIMIT: Code = Code::warning("OPT0064");
/// The placement of the changed cells harmed the design; all commits of the hold repair are undone.
pub const HOLD_PLACEMENT_LOST: Code = Code::warning("OPT0065");
/// The placement of the changed cells harmed the design; a prefix of the rounds of the hold
/// repair stays.
pub const HOLD_PLACEMENT_PREFIX: Code = Code::note("OPT0066");
/// `max_rounds` of the hold repair is 0.
pub const HOLD_BAD_ROUNDS: Code = Code::error("OPT0067");
/// A round of the hold repair was undone: hold endpoints got worse than at the start.
pub const HOLD_ROUND_HOLD: Code = Code::note("OPT0068");
/// `max_rounds` is given in the setup mode.
pub const MAX_ROUNDS_MODE: Code = Code::error("OPT0069");
/// `opt.repair_timing.ripple_ps` is negative.
pub const NEGATIVE_RIPPLE: Code = Code::error("OPT0070");

/// A remap round did not improve the worst slack; it is undone and the rounds end.
pub const REMAP_NO_GAIN: Code = Code::note("OPT0080");
/// The worst slack under the step model is met at the start; nothing is remapped.
pub const REMAP_MET: Code = Code::note("OPT0081");
/// The round limit ended remap rounds that still improved the worst slack.
pub const REMAP_ROUND_LIMIT: Code = Code::note("OPT0082");
/// The area remap left the design worse (unmet and slower, or no longer met) or saved no area;
/// it is undone.
pub const REMAP_AREA_UNDONE: Code = Code::note("OPT0083");
/// A remap round or the area remap could not be taken back.
pub const REMAP_UNDO_FAILED: Code = Code::error("OPT0084");
/// A remap round made no edit; the rounds end.
pub const REMAP_NO_GATE: Code = Code::note("OPT0085");
/// The design has no worst setup slack; nothing is remapped.
pub const REMAP_NO_SLACK: Code = Code::note("OPT0086");
/// A pass of the area recovery could not be taken back.
pub const REMAP_RECOVER_UNDO_FAILED: Code = Code::error("OPT0087");
/// Nets that need more than one stage of the largest allowed buffer (`select = stage`).
pub const STAGE_NETS: Code = Code::note("OPT0088");
/// `opt.logical_trees` does not read `opt.buffer.topology` and `opt.buffer.mode`.
pub const LOGICAL_IGNORES: Code = Code::note("OPT0089");
/// A `set_dont_touch` object stopped a fix of a step.
pub const DONT_TOUCH_BLOCKED: Code = Code::note("OPT0090");
/// An edit plan changes a `set_dont_touch` object.
pub const DONT_TOUCH_EDIT: Code = Code::error("OPT0091");
/// A step that rebuilds a whole structure has to change a `set_dont_touch` object.
pub const DONT_TOUCH_REBUILD: Code = Code::error("OPT0092");
/// Trees of buffers that a removal of every buffer keeps: on the clock network.
pub const KEPT_CLOCK: Code = Code::note("OPT0108");
/// Trees of buffers that a removal of every buffer keeps: named by a constraint.
pub const KEPT_CONSTRAINED: Code = Code::note("OPT0109");
/// A constraint query that the resolver of the timer cannot answer for the removal of every buffer.
pub const QUERY_UNSUPPORTED: Code = Code::error("OPT0116");
/// Buffers that a removal of every buffer keeps by a rule of the netlist.
pub const KEPT_BUFFERS: Code = Code::note("OPT0095");
/// Buffers that a removal of every buffer keeps: no plain buffer, or no input net.
pub const KEPT_NOT_PLAIN: Code = Code::note("OPT0102");
/// Buffers that a removal of every buffer keeps: they drive each other in a loop.
pub const KEPT_LOOP: Code = Code::note("OPT0103");

/// A buffer was left out: the timer has no buffer arc for it.
pub const SKIP_BUFFER_TIMING: Code = Code::note("OPT0029");
/// A buffer was left out: its library cell has no area.
pub const SKIP_BUFFER_AREA: Code = Code::note("OPT0030");

/// A buffer was left out of the cost list of the least-area buffering: its width is not a whole
/// number of placement sites.
pub const SKIP_BUFFER_SITES: Code = Code::note("OPT0096");

/// `opt.rebuffer` finished: the counts of roots rebuffered, kept and skipped.
pub const REBUFFER_DONE: Code = Code::note("OPT0097");
/// `opt.rebuffer` skipped a root that is an input port with no driving cell.
pub const REBUFFER_PORT_NO_DRIVE: Code = Code::note("OPT0098");
/// `opt.rebuffer` skipped a root whose net drives an output port.
pub const REBUFFER_OUT_PORT: Code = Code::note("OPT0099");
/// The tree rules of `opt.rebuffer` and the removal planner disagree.
pub const REBUFFER_DISAGREE: Code = Code::error("OPT0100");
/// A net left out of `opt.rebuffer`: more than one segment, or a segment with a pin of a lower
/// module.
pub const SKIP_SEGMENTS: Code = Code::note("OPT0104");
/// A net left out of `opt.rebuffer`: an input or bidirectional port beside its driver, or an
/// entry that is neither a driver pin nor an input port.
pub const SKIP_PORT_ENTRY: Code = Code::note("OPT0105");
/// A net left out of `opt.rebuffer`: the timer has no vertex for a pin or port of it.
pub const SKIP_NO_VERTEX: Code = Code::note("OPT0106");
/// A root left out of `opt.rebuffer`: a buffer of its tree has no width in whole sites.
pub const REBUFFER_NO_SITES: Code = Code::note("OPT0107");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NO_BUFFER,
        summary: "no usable buffer",
        explanation: "The list of buffers that `opt.buffer` may insert is empty after the \
                      filters. With `opt.buffers` empty the list is every buffer of the \
                      library set (found by function); a cell is left out when its Liberty \
                      `dont_use` flag is set, a pattern of `synth.dont_use` matches it, or it \
                      has a special purpose, is sequential or has no area. With `opt.buffers` set, the list is its entries \
                      after the same filters. The message names the list and the filter that \
                      removed each entry. Give a library with a buffer, or change \
                      `opt.buffers` or `synth.dont_use`. Severity: error.",
    },
    CodeInfo {
        code: NOT_A_CELL,
        summary: "buffer entry is not a library cell",
        explanation: "An entry of `opt.buffers` names no cell of the loaded library set. The \
                      message names the entry and its position. Cell names are matched \
                      exactly. Severity: error.",
    },
    CodeInfo {
        code: NOT_UNIQUIFIED,
        summary: "design is not uniquified",
        explanation: "A module has more than one instance, so its nets have no single place \
                      in the hierarchy and a buffer tree cannot be built per module segment \
                      without changing the other instances. The message names the module and \
                      two of its instances. Run the `uniquify` stage of `synthesize` first. Severity: error.",
    },
    CodeInfo {
        code: SELF_CHECK,
        summary: "buffer or resize edit failed its self-check",
        explanation: "The edit that `opt.buffer` made does not pass the independent check of \
                      the edit: an operation of a kind the edit may not use (`connect_port`, a \
                      deletion, a constant, a bulk transaction), a new instance that is not a \
                      buffer or is in another module than its nets, a pin or a net that is no \
                      longer driven by the driver it had (through new buffers only, one \
                      driver per net), a buffer that drives nothing, or a resize to a cell \
                      with another pin map, function or sequential behaviour. The message \
                      names the check, the net or pin and the reason, and the transaction is \
                      dropped, so the design is unchanged. This is a bug in the tool, not in \
                      the input; report the message. Severity: error.",
    },
    CodeInfo {
        code: NOT_A_BUFFER,
        summary: "buffer entry is not a buffer",
        explanation: "An entry of `opt.buffers` is a library cell, but not a buffer by \
                      function: it must have one input and one output that copies it. The \
                      message names the entry. Severity: error.",
    },
    CodeInfo {
        code: BAD_PLAN,
        summary: "malformed edit plan",
        explanation: "A plan names a new net that it does not have, expects a cell that the instance does not have, or comes out of net ID order. This is a bug in the tool, not in the input. Severity: error.",
    },
    CodeInfo {
        code: NOT_SCANNED,
        summary: "names of a module not scanned",
        explanation: "An edit puts a net or an instance in a module whose names were not scanned, so a free name is not known. This is a bug in the tool, not in the input. Severity: error.",
    },
    CodeInfo {
        code: PLAN_NOT_A_BUFFER,
        summary: "plan cell is not a buffer",
        explanation: "A plan puts in as a buffer a cell that is not a buffer by function. This is a bug in the tool, not in the input. Severity: error.",
    },
    CodeInfo {
        code: LEFT_TRANSITION,
        summary: "transition violation left after the repair",
        explanation: "A pin is above its transition limit after the repair stopped. The message names the pin, the driver, the net, the slew, the limit and where the limit comes from. The repair resizes a driver only to a strictly larger cell of its family and buffers a net once, so what is left needs a change that this stage does not make: a longer chain, a smaller sink load, a placement change or a looser limit. Severity: warning.",
    },
    CodeInfo {
        code: LEFT_CAPACITANCE,
        summary: "capacitance violation left after the repair",
        explanation: "A net is above the capacitance limit of its driver after the repair stopped. The message names the driver, the net, the load, the limit and where the limit comes from. Severity: warning.",
    },
    CodeInfo {
        code: LEFT_FANOUT,
        summary: "fanout violation left after the repair",
        explanation: "A net is above the fanout limit of its driver after the repair stopped. The message names the driver, the net, the fanout load, the limit and where the limit comes from (`opt.max_fanout` where neither the constraints nor the library give one). Severity: warning.",
    },
    CodeInfo {
        code: ROUND_LIMIT,
        summary: "repair stopped at the round limit",
        explanation: "The repair ran `opt.buffer.rounds` rounds and design-rule violations are left. The message gives the limit and the violations left per class. Raise `opt.buffer.rounds` to let it continue. Severity: warning.",
    },
    CodeInfo {
        code: NO_MOVE,
        summary: "repair stopped: no move left",
        explanation: "A round of the repair made no change: no violating net has a driver that can go to a strictly larger cell of its family or a net that was not buffered yet and that a tree improves. Every move is strictly monotone, so the moves run out. The message gives the violations left per class. Severity: note.",
    },
    CodeInfo {
        code: BUFFERED,
        summary: "net buffered",
        explanation: "`opt.buffer` built a buffer tree for the net. The message names the net, the number of buffers, the number of levels and the load left on the driver. The notes are in the diagnostics file in net order; the console shows the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_CLOCK,
        summary: "clock net skipped",
        explanation: "The net is driven from the clock network, which `opt.buffer` does not change. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_IDEAL,
        summary: "ideal net skipped",
        explanation: "The net is in an ideal network (`set_ideal_network`), which has no load and no delay to repair. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_FIXED,
        summary: "net with a fixed driver skipped",
        explanation: "The instance that drives the net is fixed in place, so it is not changed. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_MULTI,
        summary: "net with several drivers skipped",
        explanation: "More than one output drives the net, so one tree cannot serve it. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: MODE_DRC,
        summary: "mode drc builds no trees",
        explanation: "`opt.buffer.mode = drc` repairs design-rule violations only: the trees of the nets at the high-fanout threshold are not built, and a net gets a tree only when it violates a rule. Severity: note.",
    },
    CodeInfo {
        code: LOGICAL,
        summary: "logical topology",
        explanation: "`opt.buffer.topology = logical`: every sink is taken at the driver, the trees ignore wire length and the loads are the sum of the pin capacitances. Severity: note.",
    },
    CodeInfo {
        code: LARGE_SINK,
        summary: "sink larger than any buffer can drive",
        explanation: "The input capacitance of the pin alone is above the capacitance limit of every allowed buffer. The pin is put alone behind the largest allowed buffer. The message names the pin, its capacitance and the largest limit. Severity: warning.",
    },
    CodeInfo {
        code: LARGE_EXPOSURE,
        summary: "load behind an instance pin larger than any buffer can drive",
        explanation: "A pin of an instance in a module leads to a net of a child module, and the load that the child's part of the net leaves on its input side (its pin capacitances, the wire and the buffers the tree builds there) is above the capacitance limit of every allowed buffer. The pin is put alone behind the largest allowed buffer. The message names the pin, the net and the exposed load. Severity: warning.",
    },
    CodeInfo {
        code: NO_PROGRESS,
        summary: "buffer levels stopped without progress",
        explanation: "A level of the tree did not reduce the number of terminals: every cluster holds one terminal because the terminals are too far apart for one stage of the largest allowed buffer, and the repeaters along the Steiner edges could not bridge them. The message names the net, the segment, the terminals left and the reason the repeaters were not built (too many terminals for `opt.buffer.dp_sinks`, no placement at the candidate step within the limits, or the terminals still do not fit after the repeaters). The tree is left as it is. Severity: warning.",
    },
    CodeInfo {
        code: DP_SINKS,
        summary: "net above dp_sinks",
        explanation: "`opt.buffer.builder = vg` and the net has more sinks than `opt.buffer.dp_sinks`, so the dynamic program does not take it; the cluster builder does. The message names the net and the counts. Severity: note.",
    },
    CodeInfo {
        code: DP_FALLBACK,
        summary: "dynamic program found no solution",
        explanation: "`opt.buffer.builder = vg` and no placement of buffers at the candidate positions gives every stage within the limits (the step `opt.buffer.dp_step_um` may be too coarse). The cluster builder takes the net. The message names the net and the step. Severity: note.",
    },
    CodeInfo {
        code: SKIP_TRISTATE,
        summary: "net with a three-state driver skipped",
        explanation: "The driver of the net is a three-state output. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_CONSTANT,
        summary: "constant net skipped",
        explanation: "The net is tied to a constant. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_GUARDED,
        summary: "net in a guarded module skipped",
        explanation: "A segment of the net is in a module of a multiply instantiated block, which the database refuses to edit (`DB0021`). The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: FIXED_PORTS,
        summary: "fixed port boundaries exceed one stage",
        explanation: "The ports of a module on one net are fixed, and the load they put on it, with the wire from the input side, is above what one stage of the largest allowed buffer drives. A buffer cannot split it without a new port, and none of the ways around it worked: no port could be punched (`opt.buffer.punch` is off, the module is the top, fewer than two of the ports lead to segments that can move to a new net, or the remaining ports still exceed one stage), one buffer at the centroid of the fixed loads does not fit them, the loads behind the ports could not be brought to the input side, and, for a module entered through a port, its entry could not move to them. The fixed loads stay on the net as they are, over the limit of the stage that drives them by the amount in the message, and the rest of the net gets its tree around them. The message names the net, the module, the number of ports, the load, the distance to the farthest fixed load, the first test of the stage that fails and why each way was not taken; for a port that could not be punched it counts the ports by reason (the segment behind it has ports of its own, nothing behind it can move, it leads nowhere in the design). To remove the violation, let the ports of the module carry fewer or nearer loads (split the signal in the RTL or the floorplan) or allow a larger buffer in `opt.buffers`. Severity: warning.",
    },
    CodeInfo {
        code: PUNCHED,
        summary: "a port was punched",
        explanation: "The fixed port boundaries of a net were above one stage, so the stage added one output port to the module. The loads behind the ports that lead to segments of the parent module that could move (entered by a pin, no port on the net, no cycle) were joined on one new net of the parent module, which has its own tree, and a buffer in the module drives the new port from the net. The former ports keep their pins on nets that are left without a load. The message names the net, the module, the number of ports taken over, the load they put on the net and the loads behind them. Severity: note.",
    },
    CodeInfo {
        code: LEFT_GAIN,
        summary: "drivers left above the gain range of their fit",
        explanation: "After the repair the total load of these drivers of data nets (the pin capacitances and the wire, the larger edge, as the design-rule check reads it; on a net with the strip bound of its wire, `TIM0419`, that upper bound), divided by the input capacitance of one of their cell arcs, lies above the largest gain the delay fit of that arc was sampled at. A timer in estimate mode clamps a query above that gain, so it gives the arc a delay and slew below what the tables give. The design-rule check and the repair of `opt.buffer` read the tables and are not affected. With `timing.net_model = ceff` the fit is queried at the effective capacitance, which is at most the total, so estimate mode does not clamp every driver counted here. The message gives the count of such drivers (also the metric `opt.buffer.repair.total.gain_overloads`) and names the ten with the largest gain over the top of the range (net order on a tie): driver, cell, net, arc input pin, load, input capacitance, gain and top of the range. Severity: warning.",
    },
    CodeInfo {
        code: LEFT_NO_MOVE,
        summary: "violating net with no move left",
        explanation: "A net violates a design rule when the repair stops, and the repair has no move left for it. The message names the net, its driver, the violating classes and why: the timer gives the net no driver stage; or the driver is a port or has no cell, the cell has no larger one, or none of the strictly larger cells of its family meets the first violating limit by the stage estimate (the count of cells tried, and for the last the test it failed with its value and limit); and the net gets no tree because no buffer is allowed, the tree builder needs no buffer by its own stage estimate (the load left on the driver), the driver got a tree before, the driver is a buffer of this stage, or the port got its buffer (`OPT0035`) before. A net whose tree attempt gave up or built nothing with notes (`OPT0018`, `OPT0024` and the others of the trees) is named there, not here; a net with a move still to make at the round limit is covered by `OPT0009`; a net the repair does not take (a clock, ideal, constant or three-state net, a net with a fixed driver or several drivers, in a guarded module or without a usable shape) has only `OPT0006` to `OPT0008`. Severity: note.",
    },
    CodeInfo {
        code: PORT_BUFFER,
        summary: "buffer at an input port",
        explanation: "The repair put one buffer at a top-level input port whose net violates a design rule and has no tree left to try: the port keeps the buffer input and what cannot move (other ports bound to the net, pins that close a cycle), and the pins of the top module on the net move to the buffer output. The buffer is the smallest of the buffer list whose stage meets its limits and whose input the drive of the port meets, else the largest. The message names the net, the port, the buffer cell, the pins that moved and the loads of the port and the buffer by the stage estimate. Severity: note.",
    },
    CodeInfo {
        code: TRIAL_DEF_LOGICAL,
        summary: "trial placement file without a trial placement",
        explanation: "`opt.buffer` was given `def_out` with `opt.buffer.topology = logical`, which runs no trial placement, so there is no placement to write. The command does nothing. Severity: error.",
    },
    CodeInfo {
        code: TRIAL_DEF_PLACED,
        summary: "trial placement file on a design with a floorplan",
        explanation: "`opt.buffer` was given `def_out` on a design that already has a die, rows, tracks, I/O pins, blockages, regions, routing or a placed instance. The file holds the trial floorplan and placement only and would mix with them. The message names the first one found. The command does nothing. Severity: error.",
    },
    CodeInfo {
        code: TRIAL_DEF_UNPLACED,
        summary: "cell without a trial place",
        explanation: "A cell of the flat design that the trial placement file of `opt.buffer` (`def_out`) writes has no place in the trial placement. The message names the cell. The command takes its changes back. Severity: error.",
    },
    CodeInfo {
        code: NO_COMMITTED_PLACEMENT,
        summary: "buffer trees on a design without a committed placement",
        explanation: "`opt.buffer_trees` builds trees from the positions of the committed placement and the design has a cell with no place (status unplaced). The message names the first one. The command does nothing; run a global placement first. Severity: error.",
    },
    CodeInfo {
        code: TREES_MODE_DRC,
        summary: "buffer trees only, with the repair mode",
        explanation: "`opt.buffer_trees` was run with `opt.buffer.mode = drc`, which builds no tree for the nets at the threshold. The command builds trees only, so there is nothing for it to do. It changes nothing. Severity: error.",
    },
    CodeInfo {
        code: NO_IO_PLACE,
        summary: "buffer trees on a design with an I/O pin without a place",
        explanation: "`opt.buffer_trees` builds trees from the positions of the committed placement, and a port of the top module that is connected to a net has no placed I/O pin, so the position of its driver or load is unknown (the timer cannot place the net either). The message names the first such port. The command does nothing; place the pins first. Severity: error.",
    },
    CodeInfo {
        code: KEPT_TREES,
        summary: "inserted buffer trees kept",
        explanation: "A removal of inserted buffers (`opt.remove_buffers`, and `opt.buffer` and `opt.repair_design` before they build trees again) keeps a tree of them as it is: a buffer of the tree is no buffer by function or has a connected pin besides its input and output, a net it drives carries a port, routing or a constant, or has a pin that drives or is bidirectional, a buffer of the tree is fixed, or the buffers drive each other in a loop. One note per reason gives the count of trees and names the first. Severity: note.",
    },
    CodeInfo {
        code: REMOVAL_CHECK,
        summary: "self-check of a removal failed",
        explanation: "The independent check of a removal of inserted buffers found an edit it does not allow: an operation other than a connection, an instance deletion or a net deletion; a deleted instance that was not inserted by a repair step, is no buffer by function or had another connected pin; a moved pin that drives, did not come from a deleted net, or did not go to the net that its old net reached through the deleted buffers; or a deleted constant net. The message names the check and the object. The command changes nothing. Severity: error.",
    },
    CodeInfo {
        code: REMOVAL_CHECK_ALL,
        summary: "self-check of a removal of every buffer failed",
        explanation: "The independent check of a removal of every buffer (`scope = \"all\"`) found an edit it does not allow: an operation other than a connection, an instance deletion or a net deletion; a deleted instance that is no buffer by function, had another connected pin, is a buffer of the hold repair, has the Liberty `dont_touch`, is named by a constraint or drives a net that is on the clock network or named by a constraint; a moved pin that drives, did not come from a deleted net, or did not go to the net that its old net reached through the deleted buffers; or a deleted constant net. `OPT0040` is the same check of the removal of inserted buffers. The message names the check and the object. The command changes nothing. Severity: error.",
    },
    CodeInfo {
        code: KEPT_CLOCK,
        summary: "buffer trees kept: on the clock network",
        explanation: "`opt.remove_buffers` with `scope = \"all\"` keeps a buffer when the net it drives is on the clock network by the clock propagation of the timer (`OPT0095` has the netlist rules). The note gives the count of buffers and names the first. Severity: note.",
    },
    CodeInfo {
        code: KEPT_CONSTRAINED,
        summary: "buffer trees kept: named by constraints",
        explanation: "`opt.remove_buffers` with `scope = \"all\"` keeps a buffer when it, a pin of it, or the net it drives is named by a constraint command that the constraints keep, such as a path exception, `set_case_analysis`, `set_load`, a design-rule limit or `set_ideal_network`. The objects are found by the resolver of the timer. The note gives the count of buffers and names the first with the command and its line in the constraint file. Severity: note.",
    },
    CodeInfo {
        code: QUERY_UNSUPPORTED,
        summary: "constraint query not supported by the removal of every buffer",
        explanation: "`opt.remove_buffers` with `scope = \"all\"` finds the objects the constraints name with the resolver of the timer. A query that the resolver reports as an error (`-regexp` or `-nocase`, a spent lookup budget, or any other) leaves open which buffers the command names. The message names the command, its line and what the resolver said. The command changes nothing; write the query with wildcard patterns, or use `scope = \"marked\"`. Severity: error.",
    },
    CodeInfo {
        code: KEPT_BUFFERS,
        summary: "buffers kept by a rule of the netlist",
        explanation: "`opt.remove_buffers` with `scope = \"all\"` keeps a buffer on its own when the net it drives carries a port, has routing, is constant or has another driver or a bidirectional pin, or when the buffer is fixed (`OPT0108` and `OPT0109` are the clock network and the constraints, `OPT0102` and `OPT0103` cells that are no plain buffer and loops). One note per reason gives the count of buffers and names the first. Severity: note.",
    },
    CodeInfo {
        code: KEPT_NOT_PLAIN,
        summary: "buffers kept: no plain buffer or no input net",
        explanation: "`opt.remove_buffers` with `scope = \"all\"` keeps a cell of its candidates that is no plain buffer: it has a connected pin besides its input and output, or its input pin is not connected to a net. One note gives the count of cells and names the first. Severity: note.",
    },
    CodeInfo {
        code: KEPT_LOOP,
        summary: "buffers kept: they drive each other in a loop",
        explanation: "`opt.remove_buffers` with `scope = \"all\"` keeps buffers that drive each other in a loop, since no net outside the loop could take over their sinks. One note gives the count of buffers and names the first. Severity: note.",
    },
    CodeInfo {
        code: NO_INSERTED,
        summary: "no inserted buffer",
        explanation: "The design has no instance marked as inserted by a repair step, so the removal has nothing to take out. A design read from a netlist file has no marks: its buffers count as netlist cells. Severity: note.",
    },
    CodeInfo {
        code: RECOVER_UNDO,
        summary: "recovery could not undo a try",
        explanation: "The recovery of `opt.repair_design` takes inserted buffers out on trial and undoes the edit when a design rule or the slack gets worse; the undo of the database failed. The message gives the reason. The command takes back all its commits. Severity: error.",
    },
    CodeInfo {
        code: CHANGED_MOVES,
        summary: "moves of the changed cells to free sites",
        explanation: "With `legalize_changed`, `opt.repair_design` puts the buffers it inserted and the cells it resized on the nearest free sites; the cells around them may move to make room, or none does when `OPT0056` says the placement fell back. The message gives how many of them moved, the median and the largest move and the cell that moved farthest. Severity: note.",
    },
    CodeInfo {
        code: TOPOLOGY_UNUSED,
        summary: "opt.buffer.topology not used",
        explanation: "`opt.repair_design` works on the committed placement and does not read `opt.buffer.topology`; the knob was set to another value than its default. Severity: note.",
    },
    CodeInfo {
        code: SKIP_SHAPE,
        summary: "net skipped: no usable shape",
        explanation: "The net has no driver, has a bidirectional terminal or lies in a module the top does not reach. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_SEGMENTS,
        summary: "net skipped by opt.rebuffer: several segments or a pin of a lower module",
        explanation: "`opt.rebuffer` builds the tree of a net that lies in one module. A net with more than one module segment, or a segment with a pin of an instance of a lower module, is left as it is. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_PORT_ENTRY,
        summary: "net skipped by opt.rebuffer: a port beside the driver or no usable entry",
        explanation: "`opt.rebuffer` takes as the root of a net its driver pin or a top-level input port. A net with an input or bidirectional port beside its driver, or whose entry is neither, is left as it is. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_NO_VERTEX,
        summary: "net skipped by opt.rebuffer: the timer has no vertex for a pin or port",
        explanation: "`opt.rebuffer` reads the places and capacitances of the pins of a net from the timer. A net with a pin or port that the timer has no vertex for is left as it is. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_NO_SITES,
        summary: "root skipped by opt.rebuffer: a buffer of no width in whole sites",
        explanation: "The width of the tree is the sum of the widths of its buffers in placement sites, and the old tree is judged by it. A buffer of the old tree whose cell has no site, a site of no width, or a width that is not a whole number of site widths has no such cost, so the root is left as it is; no width is rounded. The message gives the count and names the first cell. Severity: note.",
    },
    CodeInfo {
        code: SKIP_BUFFER_TIMING,
        summary: "buffer left out: no buffer timing arc",
        explanation: "A cell of the buffer list is a buffer by function, but the timer does not \
                      see it as one: it needs one input, one output and one positive unate \
                      combinational arc. The cell is not used. The message names the cell. \
                      Severity: note.",
    },
    CodeInfo {
        code: SKIP_BUFFER_AREA,
        summary: "buffer left out: no area",
        explanation: "A cell of the buffer list has no area in the library, so the smallest \
                      buffer cannot be chosen by area. The cell is not used. The message \
                      names the cell. Severity: note.",
    },
    CodeInfo {
        code: SKIP_BUFFER_SITES,
        summary: "buffer left out: its width is not a whole number of sites",
        explanation: "The least-area buffering of a required-time floor costs a buffer by its \
                      width in placement sites, an integer. A cell of the buffer list has no \
                      site, a site of no width, or a width that is not a whole number of its \
                      site widths, so it has no such cost and is not used by that buffering. \
                      The message names the cell, its width and the site width in database \
                      units. Severity: note.",
    },
    CodeInfo {
        code: PASS_LIMIT,
        summary: "timing repair stopped at the pass limit",
        explanation: "`opt.repair_timing` made `opt.repair_timing.passes` passes and setup violations are left. The message gives the limit, the worst slack, the total negative slack and the violating endpoints left. Raise the knob to let it continue. Severity: warning.",
    },
    CodeInfo {
        code: BATCH_UNDONE,
        summary: "timing repair batch undone",
        explanation: "A batch of moves of the total phase of `opt.repair_timing` was taken back: the total negative slack was not strictly better or the worst slack was lower. The batch is tried again in halves, as often as `2 * ceil(log2(n)) + 1` judgements allow for a batch of n moves. The message gives the figures before and after and the number of moves. Severity: note.",
    },
    CodeInfo {
        code: TOTAL_NO_MOVE,
        summary: "timing repair found no move in the total phase",
        explanation: "No stage of the worst paths of the violating endpoints has a move that gains by the stage estimate within the limits; the total phase and the cycle end (the command ends unless the cycle gained, `OPT0120`). The message gives the stages looked at and the stages left out as clock, sequential, fixed or port stages. Severity: note.",
    },
    CodeInfo {
        code: WNS_PHASE_END,
        summary: "timing repair worst-slack phase ended",
        explanation: "The worst-slack phase of `opt.repair_timing` ended: every endpoint below the margin is fixed or given up (`OPT0115`), or the pass budget of the phase (`opt.repair_timing.stage_budget` passes per stage of the first path) is spent. The message gives the passes made and the endpoints given up for no gain or for no move. The total phase follows. Severity: note.",
    },
    CodeInfo {
        code: TOTAL_PATIENCE,
        summary: "timing repair total phase stopped: no gain",
        explanation: "The total phase of `opt.repair_timing` kept `opt.repair_timing.total_patience` batches in a row without a gain in the total negative slack and stopped. The cycle ends (the command ends unless the cycle gained, `OPT0120`). Severity: note.",
    },
    CodeInfo {
        code: ENDPOINT_GIVEN_UP,
        summary: "timing repair gave up an endpoint",
        explanation: "The worst-slack phase of `opt.repair_timing` gave up an endpoint: `opt.repair_timing.endpoint_patience` passes in a row did not improve it, or no stage of its worst path has a move left. The best state of the endpoint is put back. The message gives the reason, the passes and the slack. Severity: note.",
    },
    CodeInfo {
        code: CYCLE_RESTART,
        summary: "timing repair starts another cycle",
        explanation: "A cycle of `opt.repair_timing` (the worst-slack phase and the total phase) ended and its figures are strictly better than at its start (the total negative slack, then the worst slack): the endpoints given up, the pass budget of the worst-slack phase and the state of the total phase start again, and the passes go on from the design as it is. The command ends when a cycle gains nothing, at `opt.repair_timing.passes` or when no endpoint is below the margin. The message gives the cycle, the passes so far and the figures at its start and end. Severity: note.",
    },
    CodeInfo {
        code: ROUND_HOLD_ENDPOINTS,
        summary: "timing repair round undone: hold endpoints got worse",
        explanation: "A round of `opt.repair_timing` improved setup but was taken back, with no other round, because at least one hold endpoint had a slack below zero and below its slack at the start of the command (a new violation, or a violation made worse; a violation that is not worse and a positive slack that stays at or above zero never count, and there is no tolerance). The message gives the count of those endpoints and the worst slack among them, and the row of the round has both. The phase ends. Severity: note.",
    },
    CodeInfo {
        code: HOLD_ROUND_SETUP,
        summary: "hold repair round undone: setup endpoints got worse",
        explanation: "A round of `opt.repair_timing` with `mode = \"hold\"` improved hold but was taken back, with no other round, because at least one setup endpoint had a slack below zero and below its slack at the start of the command (a new violation or a worse one; a setup violation that is not worse never counts, and there is no tolerance). The message gives the count of those endpoints and the worst slack among them, and the row of the round has both. The command goes on to the removal of surplus hold buffers. Severity: note.",
    },
    CodeInfo {
        code: HOLD_ROUND_NO_GAIN,
        summary: "hold repair round undone: no gain",
        explanation: "A round of `opt.repair_timing` with `mode = \"hold\"` did not improve the hold figures strictly (the total negative hold slack, then the worst hold slack, in fixed point) and was taken back. The message gives the figures before and after. The command goes on to the removal of surplus hold buffers. Severity: note.",
    },
    CodeInfo {
        code: HOLD_ROUND_HOLD,
        summary: "hold repair round undone: hold endpoints got worse",
        explanation: "A round of `opt.repair_timing` with `mode = \"hold\"` was taken back because at least one hold endpoint had a slack below zero and below its slack at the start of the command (a new violation or a worse one; there is no tolerance). The message gives the count and the worst slack; the row of the round has both. The command goes on to the removal of surplus hold buffers. Severity: note.",
    },
    CodeInfo {
        code: REMAP_NO_GAIN,
        summary: "a remap round did not improve the worst slack",
        explanation: "A round of `opt.remap_timing` remapped the critical region and sized the cells it touched, and the worst setup slack under the step model was not strictly better than before the round (the figures are fixed-point). The round is taken back and the rounds end, since the same round would be made again. The message gives the slack before and after. Severity: note.",
    },
    CodeInfo {
        code: REMAP_MET,
        summary: "the worst slack is met at the start of the remap",
        explanation: "The worst setup slack of the design under the step model of `opt.remap_timing` is zero or more before any round. There is no critical region, so nothing is remapped and the design is as it was. Severity: note.",
    },
    CodeInfo {
        code: REMAP_ROUND_LIMIT,
        summary: "the round limit ended remap rounds that still gained",
        explanation: "`opt.remap_timing.rounds` rounds were kept and the last of them still improved the worst setup slack. The limit is a cost cap. The message gives the limit and the worst slack at its end. Severity: note.",
    },
    CodeInfo {
        code: REMAP_AREA_UNDONE,
        summary: "the area remap of opt.remap_timing is undone",
        explanation: "The area remap that follows the rounds of `opt.remap_timing` is kept when the worst setup slack is not worse than before or is still met, and the cell area is smaller. It was not kept: the worst slack ended below both, or no cell area was saved. It is taken back; the cells of the kept rounds stay. The message gives the slack and the area before and after. Severity: note.",
    },
    CodeInfo {
        code: REMAP_UNDO_FAILED,
        summary: "a remap round or the area remap could not be taken back",
        explanation: "A round of `opt.remap_timing` did not improve the worst slack, or its area remap was not kept, and the database could not undo its transaction. The command fails and takes back the commits it made. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: REMAP_NO_GATE,
        summary: "a remap round made no edit",
        explanation: "A round of `opt.remap_timing` made no edit: no gate was in the scope, no region was remapped (the message gives the regions found and how many could not be read, needed a buffer the libraries lack or had a cover that reads a constant), or every region was unchanged (its cover is its cells) and there was nothing to size. A leaf net that is a constant of the timer does not stop a region. The rounds end. The round is in the output with the same counts. Severity: note.",
    },
    CodeInfo {
        code: REMAP_NO_SLACK,
        summary: "no worst setup slack for the remap",
        explanation: "The design has no setup endpoint with a constrained path under the step model of `opt.remap_timing`, so there is no worst slack to improve. Nothing is remapped and the output says `no_slack`. Severity: note.",
    },
    CodeInfo {
        code: REMAP_RECOVER_UNDO_FAILED,
        summary: "a pass of the area recovery could not be taken back",
        explanation: "A pass of the area recovery of `opt.remap_timing` made the worst slack, the total negative slack or the number of violating endpoints worse, and the database could not undo its transaction. The command fails and takes back the commits it made. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: STAGE_NETS,
        summary: "nets that need more than one stage of the largest buffer",
        explanation: "The tree commands with `select = stage` choose the nets with at least two load terminals that one stage of the largest allowed buffer cannot carry: the load is above the stage-effort bound (`map.gain` or `opt.fanout_gain` times the input capacitance of that buffer), or the load, the worst slew or the fanout breaks a limit of that buffer at `opt.buffer.limit_share`. The note gives the count, the buffer and the ten nets with the largest load: net, sinks, the limit broken, its value and the limit. The rule reads no slack. Severity: note.",
    },
    CodeInfo {
        code: LOGICAL_IGNORES,
        summary: "opt.logical_trees does not read buffer topology and mode",
        explanation: "`opt.logical_trees` builds its trees with every sink at its driver and builds one for each net its `select` rule chooses, so it reads neither `opt.buffer.topology` nor `opt.buffer.mode`. The note names the knobs that were set to another value than their default and are ignored. Severity: note.",
    },
    CodeInfo {
        code: MAX_ROUNDS_MODE,
        summary: "max_rounds is for the hold mode",
        explanation: "The parameter `max_rounds` of `opt.repair_timing` is given with `mode = \"setup\"`, which reads `opt.repair_timing.passes` only. Leave it out, or set `mode = \"hold\"`. Severity: error.",
    },
    CodeInfo {
        code: NEGATIVE_RIPPLE,
        summary: "ripple tolerance is negative",
        explanation: "The knob `opt.repair_timing.ripple_ps`, how far an endpoint may end below its floor in the do-no-harm guards, is below 0. Give 0 for the strict guard or a positive value. Severity: error.",
    },
    CodeInfo {
        code: HOLD_NO_MOVE,
        summary: "hold repair found no move",
        explanation: "In a round of `opt.repair_timing` with `mode = \"hold\"` no hold-violating endpoint has a buffer that meets the slew and capacitance limits and leaves its setup slack at or above its floor (the lower of its slack at the start of the command and zero), a register that can be sized, or a data pin that can take a buffer. The message gives the endpoints read and why the others were left out (an endpoint is also left out once a buffer of the command on its pin made an endpoint worse). The command goes on to the removal of surplus hold buffers. Severity: note.",
    },
    CodeInfo {
        code: HOLD_ROUND_LIMIT,
        summary: "hold repair stopped at its round limit",
        explanation: "`opt.repair_timing` with `mode = \"hold\"` reached `max_rounds` (default `opt.repair_timing.hold_rounds`) with hold endpoints below zero. The message gives the worst hold slack, the total and the endpoints left. Severity: warning.",
    },
    CodeInfo {
        code: HOLD_PLACEMENT_LOST,
        summary: "hold repair: no prefix of the rounds survives the placement",
        explanation: "After `opt.repair_timing` with `mode = \"hold\"` placed the buffers it inserted and the cells it resized, a setup endpoint or a hold endpoint was below zero and below its slack at the start of the command, and no prefix of the kept rounds placed without that, so the command took back all its commits. The message gives the count of the harmed endpoints of each kind, the worst slack among them and the placements made. Severity: warning.",
    },
    CodeInfo {
        code: HOLD_PLACEMENT_PREFIX,
        summary: "hold repair: the placement did harm, a prefix of the rounds stays",
        explanation: "After `opt.repair_timing` with `mode = \"hold\"` placed the cells of all its kept rounds, a setup or hold endpoint was below zero and below its slack at the start of the command. The command took back the newest rounds by bisection over the prefixes and placed again, and kept the largest prefix whose placement does no harm. The message gives the rounds kept of the total and the placements made; the rows of the dropped rounds say `dropped_by_placement`. Severity: note.",
    },
    CodeInfo {
        code: HOLD_BAD_ROUNDS,
        summary: "hold repair needs at least one round",
        explanation: "The parameter `max_rounds` of `opt.repair_timing` is 0. Give a value of 1 or more, or leave it out for `opt.repair_timing.hold_rounds`. Severity: error.",
    },
    CodeInfo {
        code: RESIZES_REVERTED,
        summary: "resizes taken back because the cell had to move too far",
        explanation: "After `opt.repair_timing` placed the cells it resized on free sites, the cells that moved farther than `opt.repair_timing.max_move_um` got their original cell back at their original place. The message gives how many cells were taken back, the passes it took and the largest move before and after. Severity: note.",
    },
    CodeInfo {
        code: WINDOW_RESULT_ILLEGAL,
        summary: "window result not legal, placed with only the changed cells",
        explanation: "With `legalize_changed`, the placement of the changed cells with the window scope (the cells around them may move) failed or left a placement that is not legal, because the design was not legal apart from the changed cells. The cells were placed again on the nearest free sites with no other cell moving. The message gives the summary of the check or the reason of the failure. Severity: note.",
    },
    CodeInfo {
        code: TAKE_BACK_ILLEGAL,
        summary: "placement after the resizes were taken back is not legal",
        explanation: "After `opt.repair_timing` took back resizes of cells that moved too far (`OPT0053`) and placed the rest again, the whole placement was not legal. The message gives the summary of the check. The command takes back all its commits. Severity: error.",
    },
    CodeInfo {
        code: PASS_MOVE_TOO_FAR,
        summary: "a pass undone: its placement moved a resized cell too far",
        explanation: "With `legalize_changed` and `opt.repair_timing.max_move_um` above 0, a pass of the setup mode of `opt.repair_timing` placed the cells it resized, and at least one of them moved farther than that bound (rectilinear). The pass is undone, its resizes and its placement, and the next pass goes on from the state before it. The message gives the round, the count of such cells and the bound; the output counts them in `reverted`. Severity: note.",
    },
    CodeInfo {
        code: PASS_START_ILLEGAL,
        summary: "design not legal at the start, passes place with no other cell moving",
        explanation: "With `legalize_changed`, the setup mode of `opt.repair_timing` checks the placement once at its start. The window placement of a pass needs every cell it does not flag to be legal, so when the design is not legal the cells of each pass go to the nearest free sites with no other cell moving. The message gives the summary of the check. It is raised once per command. Severity: note.",
    },
    CodeInfo {
        code: PASS_PLACEMENT_ILLEGAL,
        summary: "placement after the passes that placed their cells is not legal",
        explanation: "With `legalize_changed`, each pass of the setup mode of `opt.repair_timing` places the cells it resized with the window scope on a design that was legal at the start. After the last pass the command builds the placement model of the committed design once and checks it: this error says it differs from the model the passes kept (the message names the first object that differs) or that the placement is not legal (the message gives the summary of the check); only a fault of the placement of the passes can cause either. The command takes back all its commits. Severity: error.",
    },
    CodeInfo {
        code: DONT_TOUCH_BLOCKED,
        summary: "a marked don't-touch object stopped a fix",
        explanation: "A marked object stopped an edit. An instance or a net is marked, and a step that edits the netlist had a fix that would have changed it, so it left the object as it was. Keep and `set_dont_touch` are one mark: the RTL attribute `keep` (the keep flag of a register or latch, which the map writes onto the instance) and the `set_dont_touch` commands of the constraints make one set, in command order, so a later `set_dont_touch ... false` unmarks a kept instance. The steps are a resize, a buffer or buffer tree, a hold buffer, the removal of inserted buffers, the remap of a region and the split of a tie cell (`place.split_ties`). The fix was left out and the object is as it was. There is one note per object and step, in object order; the message names the object, its module, the step and the fixes. Severity: note.",
    },
    CodeInfo {
        code: DONT_TOUCH_EDIT,
        summary: "an edit plan changes a dont_touch object",
        explanation: "A plan given to the edit API resizes a marked instance, or buffers a marked net or moves a pin of a marked instance or net. A step filters its plans before the edit, so this is a fault of the step; the edit makes no change. The message names the object. Severity: error.",
    },
    CodeInfo {
        code: DONT_TOUCH_REBUILD,
        summary: "a rebuild has to change a dont_touch object",
        explanation: "`cts.build` takes out the repeaters of the clock trees and builds them again on the root nets of the trees, and it cannot leave a part of a tree as it is. A repeater it would take out, or a root net it would buffer, is marked `set_dont_touch`. The message gives the count and the first object. The command changes nothing; unmark the object or build the clock tree by other means. Severity: error.",
    },
    CodeInfo {
        code: TIMING_UNDO,
        summary: "timing repair could not undo a round",
        explanation: "`opt.repair_timing` takes a round back with the undo of the database and the undo failed. The message gives the reason. The command takes back its other commits. Severity: error.",
    },
    CodeInfo {
        code: REBUFFER_DONE,
        summary: "roots rebuffered, kept and skipped",
        explanation: "`opt.rebuffer` took the buffers out of every net and built a new buffer tree for the best required time at the driver, then recovered area within a floor. The message gives the number of roots rebuffered (a new tree), kept (the old tree won), trees above `opt.buffer.dp_sinks` and how many of those were rebuffered, and the number of nets left out for other reasons (each reason has a note of its own), the buffers out and in, and names the ten largest gains in the slack frame. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_PORT_NO_DRIVE,
        summary: "input port without a driving cell",
        explanation: "`opt.rebuffer` rebuffers the net of a top-level input port with the limits of its driving cell (`set_driving_cell`). A port without one gives the dynamic program no driver cell, so the net is left as it is. The message gives the count and names the first port. Port buffers are not part of this command. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_OUT_PORT,
        summary: "net drives an output port",
        explanation: "`opt.rebuffer` leaves the net of a root as it is when that net carries an output port of the top module: the port has no required time in the model of the tree, so no tree is judged for it. A buffer whose output net carries an output port is no member of the tree above it (the removal rules keep it): it is a leaf there and the root of its own, which this note counts. The message gives the count and names the first net. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_DISAGREE,
        summary: "rebuffer tree and removal planner disagree",
        explanation: "`opt.rebuffer` filters the buffers of a tree by the rules of the removal of every buffer, and then asks the removal planner for the strip of exactly those buffers. The planner kept the tree or a buffer of it, so the two rule sets differ. The message names the root and the reason the planner gave. The command takes back all its commits. Severity: error.",
    },
    CodeInfo {
        code: BUFFERED_CELL_DROPPED,
        summary: "repeater cell left out of the buffered-net model",
        explanation: "The characterisation of the buffered-net model (`timing.buffered = on`) left \
                      a cell of `opt.buffers` out: its steady slew and spacing did not settle, it \
                      has no arc, it meets no limit, or nothing bounds its spacing. The message \
                      names the cell and the reason. Severity: note.",
    },
    CodeInfo {
        code: STEP_MODEL_FIXES,
        summary: "a step is given a knob that its timing model fixes",
        explanation: "The step times with a named model (`m1` for the remap of the critical region), and the model fixes some knobs: `map.gain` at `timing.gain_target`, `map.fanout_term` at true, `timing.buffered` at off, `timing.delay_calc` at gain and `timing.wire` at none. The knob was given another value for the step; the model's value is used and the given value is not. The message names the model, the knob, the value it is fixed at and the given value. Leave the knob out, or set it to the value of the model. Severity: note.",
    },
    CodeInfo {
        code: ADDER_TRUTH_FAILED,
        summary: "a candidate adder could not be mapped and timed alone",
        explanation: "The stage `datapath` ranks each candidate adder by mapping it alone with the area map of the flow and timing it with the netlist timer. The map, the constraints or the timer failed for one candidate; the message names the candidate, the part that failed and its reason. The step stops with this diagnostic and the design is as it was. Report it with the design and the step knobs. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_end_with_severity() {
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(name.starts_with("OPT") || name.starts_with("APP"), "{name}");
            // The last sentence names the severity of the code itself, and nowhere else.
            let word = match c.severity() {
                sc_api::diag::Severity::Error => "error",
                sc_api::diag::Severity::Warning => "warning",
                sc_api::diag::Severity::Note => "note",
            };
            let want = format!("Severity: {word}.");
            assert!(c.explanation.ends_with(&want), "{name}");
            assert_eq!(c.explanation.matches("Severity:").count(), 1, "{name}");
        }
        assert_eq!(CODES.len(), 105);
    }
}
