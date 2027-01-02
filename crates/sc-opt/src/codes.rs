//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// The stage `datapath` could not map or time a candidate adder alone.
pub const ADDER_TRUTH_FAILED: Code = Code::error("APP1450");
/// The stage `datapath` built no graph for an arrival profile: the kit gives no model.
pub const ADDER_PROFILE_NO_MODEL: Code = Code::note("OPT0154");
/// The stage `datapath` built no graph for the arrival profile of regions above its width bound.
pub const ADDER_PROFILE_TOO_WIDE: Code = Code::note("OPT0155");
/// The stage `datapath` built adder regions as serial adders, or held some back for the margin.
pub const ADDER_SERIAL: Code = Code::note("OPT0289");
/// The stage `datapath` did not offer the serial adder: the constraints have no clock period.
pub const ADDER_SERIAL_NO_PERIOD: Code = Code::note("OPT0290");
/// A buffer tree or repair plan that needed a new port stopped at a block.
pub const BLOCK_STOP: Code = Code::note("OPT0156");
/// A repeater cell left out of the buffered-net model.
pub const BUFFERED_CELL_DROPPED: Code = Code::note("APP1213");
/// The buffer list has no usable buffer.
pub const NO_BUFFER: Code = Code::error("OPT0001");
/// An `opt.buffers` entry is not a library cell.
pub const NOT_A_CELL: Code = Code::error("OPT0002");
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
/// A top output port has a load above every buffer limit.
pub const LARGE_PORT: Code = Code::warning("OPT0110");
/// A sink is too large for any buffer.
pub const LARGE_SINK: Code = Code::warning("OPT0016");
/// A net is above `opt.buffer.dp_sinks`.
pub const DP_SINKS: Code = Code::note("OPT0017");
/// The dynamic program found no solution within the limits.
pub const DP_FALLBACK: Code = Code::note("OPT0031");
/// A level did not reduce the terminals.
pub const NO_PROGRESS: Code = Code::warning("OPT0018");
/// Roots of trees left above one stage of the largest buffer, within the limits of their driver.
pub const ROOT_OVER_STAGE: Code = Code::note("OPT0300");
/// A driver is over its slew limit with one buffer input at its pin: no tree meets the limit.
pub const DRIVER_SLEW: Code = Code::warning("OPT0301");
/// Nets whose driver stays on the net because a timing exception names it.
pub const DRIVER_KEPT: Code = Code::note("OPT0302");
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
/// The trial placement file is asked for with the logical topology.
pub const TRIAL_DEF_LOGICAL: Code = Code::error("OPT0036");
/// The trial placement file is asked for on a design with a floorplan or placement.
pub const TRIAL_DEF_PLACED: Code = Code::error("OPT0037");
/// A cell of the trial placement file has no trial place.
pub const TRIAL_DEF_UNPLACED: Code = Code::error("OPT0038");
/// `buffer_trees` on a design with a cell that has no place.
pub const NO_COMMITTED_PLACEMENT: Code = Code::error("OPT0071");
/// `buffer_trees` with `opt.buffer.mode = drc`.
pub const TREES_MODE_DRC: Code = Code::error("OPT0072");
/// `buffer_trees` on a design with a connected top port that has no placed I/O pin.
pub const NO_IO_PLACE: Code = Code::error("OPT0073");
/// Trees of inserted buffers that the removal keeps, by reason.
pub const KEPT_TREES: Code = Code::note("OPT0039");
/// The independent check of a removal failed.
pub const REMOVAL_CHECK: Code = Code::error("OPT0040");
/// The independent check of a removal of every buffer (`scope = "all"`) failed.
pub const REMOVAL_CHECK_ALL: Code = Code::error("OPT0094");
// `OPT0006` to `OPT0009`, `OPT0019` and `OPT0033` to `OPT0035` (the repair rounds of the stage
// `buffer`: violations left, the round limit, a round with no move, drivers above the gain
// range, a net with no move left, a buffer at an input port) are retired and never reused: the
// stage repairs with the pass `repair_design`, which has the codes `OPT0128` to `OPT0130`.
/// The design has no inserted buffer.
pub const NO_INSERTED: Code = Code::note("OPT0041");
/// `buffer_trees` does not read `opt.buffer.topology`.
pub const TOPOLOGY_UNUSED: Code = Code::note("OPT0042");
// `OPT0043` (the recovery of the old design-rule command could not undo a try) is retired and
// never reused.
/// How far the cells a pass inserted or resized moved to free sites.
pub const CHANGED_MOVES: Code = Code::note("OPT0044");
/// The load behind a pin that leads into a child module is too large for any buffer.
pub const LARGE_EXPOSURE: Code = Code::warning("OPT0045");
// `OPT0046`, `OPT0047`, `OPT0049` and `OPT0050` (the round limit, a round undone for setup, no
// move and patience of the first loop of `opt.repair_timing`, one whole round at a time) are
// retired and never reused.
// `OPT0048` (a round undone because the hold figures got worse) is retired and never reused:
// hold is judged per endpoint now.
// `OPT0051` (the placement of the changed cells at the end of the setup repair made a setup
// figure worse than at the start), `OPT0054` (its cost against the end of the rounds), `OPT0059`
// (it harmed hold endpoints) and `OPT0060` (a prefix of the kept rounds stayed) are retired and
// never reused: each pass of the setup repair places its own cells and is judged on them.
/// The hold repair could not undo a round.
pub const TIMING_UNDO: Code = Code::error("OPT0052");
// `OPT0053` (resizes taken back because the cell had to move too far) is retired and never
// reused: the placement of the changed cells has no bound on the move.
// `OPT0055` (the placement made the hold figures worse than at the start) is retired and
// never reused: hold is judged per endpoint now, `OPT0059`.
/// The window placement of the changed cells was not legal; they were placed with only the
/// changed cells.
pub const WINDOW_RESULT_ILLEGAL: Code = Code::note("OPT0056");
// `OPT0057` (the placement after the resizes were taken back was not legal) is retired and
// never reused.
/// The placement after the passes of the phase `setup` of `optimize` that placed their cells is
/// not legal.
pub const PASS_PLACEMENT_ILLEGAL: Code = Code::error("OPT0117");
/// The design is not legal at the start of the phase `setup` of `optimize`: the passes place their cells
/// with no other cell moving.
pub const PASS_START_ILLEGAL: Code = Code::note("OPT0119");
/// A round of the hold repair was undone: setup endpoints got worse than at the start.
pub const HOLD_ROUND_SETUP: Code = Code::note("OPT0061");
/// A round of the hold repair was undone: the hold figures did not improve strictly.
pub const HOLD_ROUND_NO_GAIN: Code = Code::note("OPT0062");
/// An endpoint was left after more passes in a row that did not improve than
/// `opt.repair_timing.stuck_passes`.
pub const ENDPOINT_STUCK: Code = Code::note("OPT0125");
/// No driver of the worst path of an endpoint has a move.
pub const ENDPOINT_NO_MOVE: Code = Code::note("OPT0126");
// `OPT0127` (a phase stopped on the fix rate of the total negative slack) is retired and never
// reused: the setup repair stops by `OPT0144` and `OPT0142`.
/// A phase of the setup repair stopped: its best state did not improve for its patience.
pub const PATIENCE_STOP: Code = Code::note("OPT0144");
/// A phase of the setup repair stopped at its most passes.
pub const PASS_BUDGET_STOP: Code = Code::warning("OPT0142");
/// A phase of the setup repair ended on its best state, taking back the passes after it.
pub const BACK_TO_BEST: Code = Code::note("OPT0143");
/// The main phase of the setup repair went back to a worst endpoint it had left stuck.
pub const REVISITS: Code = Code::note("OPT0148");
/// The main phase started again at a worst endpoint it would have left stuck.
pub const RETRIES: Code = Code::note("OPT0231");
/// The setup repair rebuffered the failing roots where it stalled and started again.
pub const STALL_REBUFFER: Code = Code::note("OPT0147");
/// The rebuffer where the setup repair stalled and the repair after it were taken back.
pub const STALL_TAKEN_BACK: Code = Code::note("OPT0242");
/// The rebuffer where the setup repair stalled could not be taken back.
pub const STALL_UNDO_FAILED: Code = Code::error("OPT0243");
/// A stall round of the setup repair with more design-rule violations got the design-rule repair.
pub const STALL_RULES_AGAIN: Code = Code::note("OPT0255");
/// The setup repair stalled in a step that places its cells, so it did not rebuffer there.
pub const STALL_PLACED: Code = Code::note("OPT0149");
/// The setup repair stalled in a step on a trial placement, so it did not rebuffer there.
pub const STALL_TRIAL: Code = Code::note("OPT0152");
/// A phase of the setup repair left endpoints above the window of the worst slack as they are.
pub const ABOVE_WINDOW: Code = Code::note("OPT0153");
/// `rebuffer` kept a narrower tree because the wider one gained too little per site.
pub const REBUFFER_AREA_BOUND: Code = Code::note("OPT0145");
/// `rebuffer` planned only the roots with a negative slack.
pub const REBUFFER_NOT_FAILING: Code = Code::note("OPT0146");
/// Going back to the best state of the engine failed.
pub const BACK_FAILED: Code = Code::error("OPT0123");
/// The hold repair found no move.
pub const HOLD_NO_MOVE: Code = Code::note("OPT0063");
/// The hold repair stopped at its round limit with hold violations left.
pub const HOLD_ROUND_LIMIT: Code = Code::warning("OPT0064");
/// The placement of the changed cells harmed the design; all commits of the hold repair are undone.
pub const HOLD_PLACEMENT_LOST: Code = Code::warning("OPT0065");
/// The placement of the changed cells harmed the design; a prefix of the rounds of the hold
/// repair stays.
pub const HOLD_PLACEMENT_PREFIX: Code = Code::note("OPT0066");
/// The placement of the changed cells harmed endpoints; their moves of the hold repair are taken
/// back and the others stay.
pub const HOLD_PLACEMENT_PART: Code = Code::note("OPT0306");
/// `max_rounds` of the hold repair is 0.
pub const HOLD_BAD_ROUNDS: Code = Code::error("OPT0067");
/// A round of the hold repair was undone: hold endpoints got worse than at the start.
pub const HOLD_ROUND_HOLD: Code = Code::note("OPT0068");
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
/// A restructure round was not judged better by the placed timer; it is undone and the rounds end.
pub const RESTRUCTURE_NO_GAIN: Code = Code::note("OPT0160");
/// The worst slack on the placed timer is met at the start; nothing is restructured.
pub const RESTRUCTURE_MET: Code = Code::note("OPT0161");
/// The round limit ended restructure rounds that still gained.
pub const RESTRUCTURE_ROUND_LIMIT: Code = Code::note("OPT0162");
/// A restructure round could not be taken back.
pub const RESTRUCTURE_UNDO_FAILED: Code = Code::error("OPT0163");
/// A restructure round made no edit; the rounds end.
pub const RESTRUCTURE_NO_GATE: Code = Code::note("OPT0164");
/// The design has no worst setup slack on the placed timer; nothing is restructured.
pub const RESTRUCTURE_NO_SLACK: Code = Code::note("OPT0165");
/// The cover model has no gate delay to turn arrivals into levels; no region is decomposed.
pub const RESTRUCTURE_NO_UNIT: Code = Code::warning("OPT0166");
/// A restructure round with better timing was undone: it added design-rule violations.
pub const RESTRUCTURE_RULES: Code = Code::note("OPT0167");
/// A restructure round was kept.
pub const RESTRUCTURE_KEPT: Code = Code::note("OPT0168");
/// Regions of a restructure round were covered in their own form: the arrival-driven form has
/// no cover.
pub const RESTRUCTURE_FORM_UNCOVERED: Code = Code::note("OPT0169");
/// Combinational cells are in no region of the restructuring on purpose.
pub const RESTRUCTURE_LEFT_OUT: Code = Code::note("OPT0250");
/// The design-rule repair of a restructure round ran again after its setup repair.
pub const RESTRUCTURE_RULES_AGAIN: Code = Code::note("OPT0230");
/// A repair round after the restructuring was kept.
pub const REPAIR_ROUND_KEPT: Code = Code::note("OPT0256");
/// A repair round after the restructuring was not better and was taken back.
pub const REPAIR_ROUND_NO_GAIN: Code = Code::note("OPT0257");
/// A repair round after the restructuring added design-rule violations and was taken back.
pub const REPAIR_ROUND_RULES: Code = Code::note("OPT0258");
/// The design-rule repair of a repair round ran again after its setup repair.
pub const REPAIR_ROUND_RULES_AGAIN: Code = Code::note("OPT0259");
/// The repair rounds stopped at their limit while still improving.
pub const REPAIR_ROUND_LIMIT: Code = Code::note("OPT0260");
/// A repair round after the restructuring could not be taken back.
pub const REPAIR_ROUND_UNDO_FAILED: Code = Code::error("OPT0261");
/// A repair round after the restructuring built the buffer trees of the failing roots again.
pub const REPAIR_ROUND_REBUFFERED: Code = Code::note("OPT0262");
/// A round of the restructuring sized the cells it made to the target gain at its splice.
pub const RESTRUCTURE_SIZED: Code = Code::note("OPT0291");
/// A round of the restructuring that was not kept runs again on the regions that ended
/// faster.
pub const RESTRUCTURE_REGIONS_AGAIN: Code = Code::note("OPT0292");
/// A round of the restructuring was kept for its higher total negative slack.
pub const RESTRUCTURE_KEPT_TOTAL: Code = Code::note("OPT0298");
/// A repair round after the restructuring was kept for its higher total negative slack.
pub const REPAIR_ROUND_KEPT_TOTAL: Code = Code::note("OPT0299");
/// The step model has no gate delay to turn arrivals into levels; the timing remap covers no
/// region in an arrival-driven form.
pub const REMAP_NO_UNIT: Code = Code::warning("OPT0232");
/// A round of the timing remap that took an arrival-driven form was run without the forms too;
/// the note says which round stays.
pub const REMAP_BOTH_WAYS: Code = Code::note("OPT0233");
/// A round of the timing remap changed nothing and the next one reads twice the critical band.
pub const REMAP_WIDENED: Code = Code::note("OPT0241");
/// A round of the restructuring with an arrival-driven form was taken back and is run once more
/// without the forms.
pub const RESTRUCTURE_AGAIN: Code = Code::note("OPT0234");
/// The stage `datapath` timed its trial with the copies of a module that several instances
/// share, because the module is no block.
pub const UNIT_SHARED_NOT_BLOCK: Code = Code::note("OPT0235");
/// The stage `datapath` could not time its trial by block units and timed it with copies.
/// The stage `datapath` timed its trial with copies because a block lies in another block.
pub const UNIT_NESTED_BLOCK: Code = Code::note("OPT0237");
/// A plan resizes or clones an instance of a block (an instance whose master is a module).
pub const BLOCK_INSTANCE_EDIT: Code = Code::error("OPT0238");
/// The stage `buffer` cannot run on the units of a design with blocks that several instances use.
pub const BUFFER_UNITS_REFUSED: Code = Code::error("OPT0239");
/// The buffering of a block raised the load at its input pins that the top sees.
pub const BUFFER_UNITS_INPUT_LOAD: Code = Code::note("OPT0240");
/// The stage `datapath` could not time its trial by block units and timed it with copies.
pub const UNIT_FALLBACK: Code = Code::note("OPT0236");
/// A pass of the area recovery could not be taken back.
pub const REMAP_RECOVER_UNDO_FAILED: Code = Code::error("OPT0087");
/// Nets that need more than one stage of the largest allowed buffer (`select = stage`).
pub const STAGE_NETS: Code = Code::note("OPT0088");
/// The pass `logical_trees` does not read `opt.buffer.topology` and `opt.buffer.mode`.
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

/// `rebuffer` finished: the counts of roots rebuffered, kept and skipped.
pub const REBUFFER_DONE: Code = Code::note("OPT0097");
/// `rebuffer` skipped a root that is an input port with no driving cell.
pub const REBUFFER_PORT_NO_DRIVE: Code = Code::note("OPT0098");
/// `rebuffer` skipped a root whose net has an output port that stays on it.
pub const REBUFFER_OUT_PORT: Code = Code::note("OPT0099");
/// The tree rules of `rebuffer` and the removal planner disagree.
pub const REBUFFER_DISAGREE: Code = Code::error("OPT0100");
/// A net left out of `rebuffer`: more than one segment, or a segment with a pin of a lower
/// module.
pub const SKIP_SEGMENTS: Code = Code::note("OPT0104");
/// A net left out of `rebuffer`: an input or bidirectional port beside its driver, or an
/// entry that is neither a driver pin nor an input port.
pub const SKIP_PORT_ENTRY: Code = Code::note("OPT0105");
/// A net left out of `rebuffer`: the timer has no vertex for a pin or port of it.
pub const SKIP_NO_VERTEX: Code = Code::note("OPT0106");
/// A root left out of `rebuffer`: a buffer of its tree has no width in whole sites.
pub const REBUFFER_NO_SITES: Code = Code::note("OPT0107");

/// The design-rule repair stopped on a segment where repeaters made no progress.
pub const DRV_NO_PROGRESS: Code = Code::warning("OPT0128");
/// A limit of a net is below what the strongest buffer can meet.
pub const DRV_LIMIT_BELOW_BUFFER: Code = Code::warning("OPT0129");
/// The summary of the design-rule repair.
pub const DRV_SUMMARY: Code = Code::note("OPT0130");
// `OPT0131` (a phase of `optimize` with no pass yet) is retired and never reused: every phase
// has a pass since `recovery` runs `recover_area`.
/// The summary of the area recovery.
pub const RECOVERY_SUMMARY: Code = Code::note("OPT0174");
/// The area recovery stopped at its pass limit while it still took cells.
pub const RECOVERY_PASS_LIMIT: Code = Code::note("OPT0175");
/// A part of a pass of the area recovery was worse on the timer and was taken back.
pub const RECOVERY_PART_UNDONE: Code = Code::note("OPT0176");
/// The area recovery could not take a part of a pass back.
pub const RECOVERY_UNDO_FAILED: Code = Code::error("OPT0177");
/// The area recovery found no timed setup endpoint.
pub const RECOVERY_UNTIMED: Code = Code::note("OPT0178");
/// The area recovery passed over members of less area that do not fit the footprint of their
/// cell, in a step that keeps the placement legal.
pub const RECOVERY_FOOTPRINT: Code = Code::note("OPT0307");
/// The summary of the buffer recovery.
pub const BUFFER_RECOVERY_SUMMARY: Code = Code::note("OPT0308");
/// Buffers whose removal alone was worse on the timer stay.
pub const BUFFER_RECOVERY_LEFT: Code = Code::note("OPT0309");
/// The buffer recovery found no timed endpoint.
pub const BUFFER_RECOVERY_UNTIMED: Code = Code::note("OPT0310");
/// The buffer recovery could not take a part of a pass back.
pub const BUFFER_RECOVERY_UNDO_FAILED: Code = Code::error("OPT0311");
/// The buffer recovery stopped at its pass limit while it still took buffers out.
pub const BUFFER_RECOVERY_PASS_LIMIT: Code = Code::note("OPT0312");
/// A buffer of the buffer move of the setup repair has no delay for an output edge.
pub const BUFFER_MOVE_NO_DELAY: Code = Code::error("OPT0313");
/// One pass of the setup sizing.
pub const SIZING_PASS: Code = Code::note("OPT0247");
/// The summary of the setup sizing.
pub const SIZING_SUMMARY: Code = Code::note("OPT0248");
/// The setup sizing could not take a part of a pass back.
pub const SIZING_UNDO_FAILED: Code = Code::error("OPT0249");
/// The setup sizing was taken back because the placement of its cells lost the gain.
pub const SIZING_PLACED_WORSE: Code = Code::note("OPT0252");
/// The setup sizing could not be taken back after the placement of its cells.
pub const SIZING_PLACE_UNDO_FAILED: Code = Code::error("OPT0253");
/// The setup sizing was taken back because its cells could not be placed.
pub const SIZING_PLACE_FAILED: Code = Code::note("OPT0254");
/// The band sizing splits no net in a step that places its cells.
pub const BAND_SPLIT_PLACED: Code = Code::note("OPT0273");
/// The band sizing has no band.
pub const BAND_NO_WIDTH: Code = Code::note("OPT0274");
/// The band sizing has no slew bound.
pub const BAND_NO_SLEW_BOUND: Code = Code::note("OPT0272");
/// The band sizing could not take a part of a pass back.
pub const BAND_UNDO_FAILED: Code = Code::error("OPT0275");
/// The band sizing was taken back after the placement of its cells.
pub const BAND_PLACED_WORSE: Code = Code::note("OPT0276");
/// The band sizing was taken back: its cells could not be placed.
pub const BAND_PLACE_FAILED: Code = Code::note("OPT0277");
/// The band sizing could not be taken back after the placement of its cells.
pub const BAND_PLACE_UNDO_FAILED: Code = Code::error("OPT0278");
/// The band sizing has no buffer for a split.
pub const BAND_NO_SPLIT_BUFFER: Code = Code::note("OPT0279");
/// One pass of the band sizing.
pub const BAND_SIZING_PASS: Code = Code::note("OPT0270");
/// The summary of the band sizing.
pub const BAND_SIZING_SUMMARY: Code = Code::note("OPT0271");
/// One iteration of the joint sizing.
pub const JOINT_SIZING_PASS: Code = Code::note("OPT0293");
/// The summary of the joint sizing.
pub const JOINT_SIZING_SUMMARY: Code = Code::note("OPT0294");
/// The joint sizing could not go back to its best state.
pub const JOINT_UNDO_FAILED: Code = Code::error("OPT0295");
/// The joint sizing does not run in a step that places its cells.
pub const JOINT_SIZING_PLACED: Code = Code::note("OPT0296");
/// `optimize` was given no phase.
pub const PHASES_EMPTY: Code = Code::error("OPT0132");
/// `optimize` chose the stage and the phases from the state of the design.
pub const STAGE_CHOSEN: Code = Code::note("OPT0303");
/// `optimize` was given no stage and the design has a global route.
pub const STAGE_ROUTED: Code = Code::error("OPT0304");
/// `optimize` was given no stage and the clock tree of the design is not live.
pub const STAGE_TREE_STALE: Code = Code::error("OPT0305");
/// `optimize` was given the parameter of a phase that does not run.
pub const PHASE_PARAM_UNUSED: Code = Code::error("OPT0133");
/// The stage `buffer` repairs on a trial placement and the topology is logical: there is none.
pub const LOGICAL_NO_REPAIR: Code = Code::warning("OPT0134");
/// `opt.buffer.setup` is on and the topology is logical: there is no trial placement to repair on.
pub const LOGICAL_NO_SETUP: Code = Code::warning("OPT0151");
/// The incremental forward clamp of `repair_design` differed from a fresh rebuild (`run.self_check`).
pub const DRV_CLAMP_CHECK: Code = Code::error("OPT0135");
/// Drivers got the fallback fanout limit.
pub const DRV_FALLBACK_FANOUT: Code = Code::note("OPT0139");
/// A net of the trees has sinks with no required time: their clusters are sized by the limits.
pub const UNTIMED_SINKS: Code = Code::note("OPT0141");
/// The nets of the tree regime of the step model and the trees built for their required times.
pub const TIMING_TREES: Code = Code::note("OPT0150");
/// The nets above the target gain or the fanout bound and the trees built for them.
pub const GAIN_TREES: Code = Code::note("OPT0297");

/// `rebuffer` gave drivers another cell with their tree.
pub const REBUFFER_RESIZED: Code = Code::note("OPT0140");

/// Nets still break a limit at the end of the design-rule repair and no move is left.
pub const DRV_LEFT_OVER: Code = Code::warning("OPT0137");

/// Nets were moved over a limit by an edit made after the design-rule repair read them.
pub const DRV_LEFT_LATE: Code = Code::warning("OPT0138");

/// Buffers the design-rule repair could not classify by family and kept out of its list.
pub const DRV_BUFFER_UNCLASSIFIED: Code = Code::note("OPT0170");

/// The library gives its buffers no family, so the design-rule repair takes every buffer.
pub const DRV_NO_BUFFER_FAMILIES: Code = Code::note("OPT0171");

/// Buffers of a family other than the data family, kept out of the list of the design-rule repair.
pub const DRV_BUFFER_OTHER_FAMILY: Code = Code::note("OPT0172");

/// The footprints of the buffers name one size each, so the design-rule repair takes every buffer.
pub const DRV_BUFFER_FAMILY_PER_SIZE: Code = Code::note("OPT0173");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: STALL_REBUFFER,
        summary: "rebuffer where the setup repair stalled",
        explanation: "The main phase of the setup repair left the endpoint that follows the worst endpoint of the design after `opt.repair_timing.stuck_passes` passes in a row that were not better, and rounds of `opt.repair_timing.stall_rounds` were left. The phase ended on its best state, with no last gasp; the pass `rebuffer` rebuilt the trees of the roots below slack 0 only, keeping a wider tree only when its gain pays for its width under `opt.repair_timing.stall_area_bound` (`OPT0145`, `OPT0146`); then the repair started again from the worst endpoint. The message gives the pass, the endpoints below 0, the bound and the rounds left. Severity: note.",
    },
    CodeInfo {
        code: STALL_TAKEN_BACK,
        summary: "rebuffer where the setup repair stalled taken back",
        explanation: "The setup repair rebuffered where its main phase stalled and started again (`OPT0147`). The placed timer judges the state after that repair against the state before the rebuffer: the round stays when the timing is the same or better by the rule of the best state of a phase (a higher worst slack, or a higher total negative slack while the worst slack is equal or at most `opt.repair_timing.wns_band_pct` percent of the shortest clock period below the highest worst slack the step had at the start or the end of a round) and the design has no more design-rule violations, after the design-rule repair of `OPT0255` where the round broke a rule. Otherwise the rebuffer and the repair after it are taken back with their notes and rows. The repair then goes on from the state before them as it does with no rounds of `opt.repair_timing.stall_rounds` left: the stuck endpoint is parked, and the later endpoints and the last gasp run. The message gives the figures of both states, those after the design-rule repair when it ran and did not keep the round, and the band in ps. Severity: note.",
    },
    CodeInfo {
        code: STALL_UNDO_FAILED,
        summary: "rebuffer where the setup repair stalled could not be taken back",
        explanation: "The rebuffer where the setup repair stalled and the repair after it were judged worse than the state before them and the database could not undo their transactions. The command fails and takes back the commits it made. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: STALL_RULES_AGAIN,
        summary: "design-rule repair of a rebuffer where the setup repair stalled",
        explanation: "The setup repair rebuffered where its main phase stalled and started again (`OPT0147`), and the state after that repair has timing the judge of the round keeps and more design-rule violations than the state before the rebuffer: the repair makes cells larger and moves sinks, which can put a net it did not edit over a limit. The design-rule repair runs once on the design and the round is judged again. The repair works on the whole design, so it also mends the violations that were there before the round, and the round is judged with their cost. A round it mends stays; a round it does not mend, or whose timing the judge no longer keeps after it, is taken back with this note and the notes of the repair, and `OPT0242` then gives the figures the repair left. The message gives the design-rule violations after the round and before it. Severity: note.",
    },
    CodeInfo {
        code: STALL_PLACED,
        summary: "no rebuffer where the setup repair stalled: the step places its cells",
        explanation: "The main phase of the setup repair left the endpoint that follows the worst endpoint of the design stuck while rounds of `opt.repair_timing.stall_rounds` were left, but the step places the cells it changes (`legalize_changed`), and the pass `rebuffer` puts its buffers where its tree puts them, off the sites. The step does not rebuffer and goes on as it does with no rounds left (`OPT0148`). Raised once per step, with the pass. Severity: note.",
    },
    CodeInfo {
        code: STALL_TRIAL,
        summary: "no rebuffer where the setup repair stalled: the step reads a trial placement",
        explanation: "The main phase of the setup repair left the endpoint that follows the worst endpoint of the design stuck while rounds of `opt.repair_timing.stall_rounds` were left, but the step runs on the trial placement of the stage `buffer` (`opt.buffer.setup`), and the pass `rebuffer` reads the committed placement only, which has no position there. The step does not rebuffer and goes on as it does with no rounds left (`OPT0148`). Raised once per step, with the pass. Severity: note.",
    },
    CodeInfo {
        code: ABOVE_WINDOW,
        summary: "endpoints above the window of the worst slack were left as they are",
        explanation: "A phase of the setup repair ended with the worst slack below the margin, and endpoints below the margin were not repaired, or not repaired to the margin, because their slack is more than `opt.repair_timing.crit_window_pct` percent of the shortest clock period above the worst slack. The achieved period is set by the worst slack, so a repair of these endpoints would add area and no period. The endpoint that follows the worst endpoint has the margin as its goal, and the note is raised only when the phase ends with the worst slack below the margin. The message gives the phase, the count of endpoints, the window in ps and the worst slack at the end of the phase. A wider window repairs them. Severity: note.",
    },
    CodeInfo {
        code: REVISITS,
        summary: "worst endpoint revisited after it was left stuck",
        explanation: "The main phase of the setup repair leaves an endpoint after `opt.repair_timing.stuck_passes` passes in a row that are not better (`OPT0125`). When that endpoint is the one that follows the worst endpoint of the design, the phase goes back to it after a later endpoint, once its slack has moved by more than the band of the worst slack (`opt.repair_timing.wns_band_pct`) since it was left, at most `opt.repair_timing.revisits` times in the phase. The message gives the revisits, the band in ps and how many of them raised the worst slack. Severity: note.",
    },
    CodeInfo {
        code: RETRIES,
        summary: "worst endpoint started again with the moves taken back left out",
        explanation: "The main phase of the setup repair goes back to the last checkpoint of an endpoint after `opt.repair_timing.stuck_passes` passes in a row that are not better, and puts the moves of those passes that were not better than their own start on the tabu list. When the endpoint is the one that follows the worst endpoint of the design and at least one move went on the list, the phase starts again at it from that checkpoint, so it makes other moves, at most `opt.repair_timing.retries` times in a row; a kept pass sets the count to 0. Only after that, or when a new start finds no move that is not on the list, is the endpoint left (`OPT0125`). A search that ends at the stuck endpoint for a stall round (`OPT0147`) is not started again. The message gives the retries of the phase, the passes of one try and how many retries were followed by a kept pass. Severity: note.",
    },
    CodeInfo {
        code: ENDPOINT_STUCK,
        summary: "endpoint left after passes that did not improve",
        explanation: "The setup repair left an endpoint because more passes in a row than `opt.repair_timing.stuck_passes` (51 at the default of 50) were not better than the last checkpoint by the judgement of the engine. The design went back to the last pass that did. The message gives the count of such endpoints and the first. Severity: note.",
    },
    CodeInfo {
        code: ENDPOINT_NO_MOVE,
        summary: "endpoint with no move",
        explanation: "No driver on the worst path of an endpoint has a move: the stage is clock, fixed, not described, or no move of the sequence applies or is legal. The endpoint is left. The message gives the count of such endpoints and the first. Severity: note.",
    },
    CodeInfo {
        code: PATIENCE_STOP,
        summary: "setup repair stopped: no better state for its patience",
        explanation: "A phase of the setup repair keeps its best state: the highest worst slack, then the highest total negative slack, then, at a total of 0, the highest total of the slacks below the margin, read at each checkpoint. It stopped because `opt.repair_timing.patience` passes in a row gave no better one. The message gives the phase, the pass, the patience and the best figures. Severity: note.",
    },
    CodeInfo {
        code: PASS_BUDGET_STOP,
        summary: "setup repair stopped at its most passes",
        explanation: "A phase of the setup repair made `opt.repair_timing.max_passes` passes while it still found better states within its patience, and stopped. Endpoints below the margin may be left that more passes would repair. The message gives the phase, the passes and the best figures. Severity: warning.",
    },
    CodeInfo {
        code: BACK_TO_BEST,
        summary: "setup repair phase ended on its best state",
        explanation: "A phase of the setup repair keeps its best state (see `OPT0144`) and a mark of the journal at it. When the phase ends on a state that is not as good as its best, the journal goes back to that mark, so the kept passes after the best state are taken back. The message gives the phase, the pass of the best state, the passes made, the kept passes taken back and the figures of both states. Severity: note.",
    },
    CodeInfo {
        code: BACK_FAILED,
        summary: "engine could not go back to its best state",
        explanation: "The step of the optimisation engine had to take the journal back to its best mark and the database refused. The message gives the database error. Severity: error.",
    },
    CodeInfo {
        code: NO_BUFFER,
        summary: "no usable buffer",
        explanation: "The list of buffers that the stage `buffer` may insert is empty after the \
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
        code: SELF_CHECK,
        summary: "buffer or resize edit failed its self-check",
        explanation: "The edit that the stage `buffer` made does not pass the independent check of \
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
        code: BUFFERED,
        summary: "net buffered",
        explanation: "The stage `buffer` built a buffer tree for the net. The message names the net, the number of buffers, the number of levels and the pin load left on the driver: the input capacitances of the pins and ports that stay on the net, with no wire (the wire of the net is not in this figure, so a long wire to a load that stays can leave the driver with far more than it). The notes are in the diagnostics file in net order; the console shows the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_CLOCK,
        summary: "clock net skipped",
        explanation: "The net is driven from the clock network, which the stage `buffer` does not change. The message gives the count. Severity: note.",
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
        code: LARGE_PORT,
        summary: "port load larger than any buffer can drive",
        explanation: "The `set_load` of an output port of the top is above the capacitance limit of every allowed buffer. The port is put alone behind the largest allowed buffer, which then breaks its own limit; only a larger driver or a smaller load removes that. The message names the port, its load and the largest limit. Severity: warning.",
    },
    CodeInfo {
        code: LARGE_EXPOSURE,
        summary: "load behind an instance pin larger than any buffer can drive",
        explanation: "A pin of an instance in a module leads to a net of a child module, and the load that the child's part of the net leaves on its input side (its pin capacitances, the wire and the buffers the tree builds there) is above the capacitance limit of every allowed buffer. The pin is put alone behind the largest allowed buffer. The message names the pin, the net and the exposed load. Severity: warning.",
    },
    CodeInfo {
        code: NO_PROGRESS,
        summary: "buffer levels stopped without progress",
        explanation: "A level of the tree did not reduce the number of terminals (every cluster holds one terminal, because the terminals are too far apart for one stage of the largest allowed buffer), and the driver of the net, or one stage of that buffer for a segment that no driver feeds, breaks a limit with them. The message names the net, the segment, the terminals left, the limit that is broken with its value, and what became of the repeaters along the Steiner edges: they were not built (too many terminals for `opt.buffer.dp_sinks`, no placement at the candidate step within the limits, or a logical topology), or they were built and the terminals left still do not fit. The tree is left as it is, and a design-rule repair after it reads the net again. Severity: warning.",
    },
    CodeInfo {
        code: ROOT_OVER_STAGE,
        summary: "roots of trees above one stage of the largest buffer",
        explanation: "Under `select = stage` the root of a tree is also asked to be one stage of the largest allowed buffer, which for timed sinks holds its load to the gain target. The levels and the repeaters of these nets stopped with a load above that stage that meets the capacitance, fanout and transition limits of the driver, so no design rule is broken and the tree is kept. The note gives the count and the net that is farthest above its bound. Severity: note.",
    },
    CodeInfo {
        code: DRIVER_SLEW,
        summary: "driver over its slew limit whatever the tree",
        explanation: "The driver of the net is over its transition limit (at `opt.buffer.limit_share`) even with one buffer input at its own pin, so no tree of buffers meets the limit. The slew at the inputs of the driver is too large, or the driver is too weak: a repair of the nets in front of it or a larger cell is needed, which the tree step does not make. The tree is left as it is. Severity: warning.",
    },
    CodeInfo {
        code: DRIVER_KEPT,
        summary: "driver kept on a net that an exception names",
        explanation: "The loads at the ports of a net are to go behind a buffer that drives the net, which moves the driver to a new net together with the other loads. A `-through` list of a timing exception names the net, so the loads that follow the driver would leave the exception. The driver stays on the net with no buffer in front of the ports, and the tree is built on the other loads. The ports can stay over a limit, which the other notes of the step and the design-rule check name. The note gives the count of these nets and the first. Severity: note.",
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
        code: TRIAL_DEF_LOGICAL,
        summary: "trial placement file without a trial placement",
        explanation: "The stage `buffer` was given `def_out` with `opt.buffer.topology = logical`, which runs no trial placement, so there is no placement to write. The stage does nothing. Severity: error.",
    },
    CodeInfo {
        code: TRIAL_DEF_PLACED,
        summary: "trial placement file on a design with a floorplan",
        explanation: "The stage `buffer` was given `def_out` on a design that already has a die, rows, tracks, I/O pins, blockages, regions, routing or a placed instance. The file holds the trial floorplan and placement only and would mix with them. The message names the first one found. The stage does nothing. Severity: error.",
    },
    CodeInfo {
        code: TRIAL_DEF_UNPLACED,
        summary: "cell without a trial place",
        explanation: "A cell of the flat design that the trial placement file of the stage `buffer` (`def_out`) writes has no place in the trial placement. The message names the cell. The stage takes its changes back. Severity: error.",
    },
    CodeInfo {
        code: NO_COMMITTED_PLACEMENT,
        summary: "buffer trees on a design without a committed placement",
        explanation: "`buffer_trees` builds trees from the positions of the committed placement and the design has a cell with no place (status unplaced). The message names the first one. The command does nothing; run a global placement first. Severity: error.",
    },
    CodeInfo {
        code: TREES_MODE_DRC,
        summary: "buffer trees only, with the repair mode",
        explanation: "`buffer_trees` was run with `opt.buffer.mode = drc`, which builds no tree for the nets at the threshold. The command builds trees only, so there is nothing for it to do. It changes nothing. Severity: error.",
    },
    CodeInfo {
        code: NO_IO_PLACE,
        summary: "buffer trees on a design with an I/O pin without a place",
        explanation: "`buffer_trees` builds trees from the positions of the committed placement, and a port of the top module that is connected to a net has no placed I/O pin, so the position of its driver or load is unknown (the timer cannot place the net either). The message names the first such port. The command does nothing; place the pins first. Severity: error.",
    },
    CodeInfo {
        code: KEPT_TREES,
        summary: "inserted buffer trees kept",
        explanation: "A removal of inserted buffers (`remove_buffers`, and the stage `buffer` and `opt.repair_design` before they build trees again) keeps a tree of them as it is: a buffer of the tree is no buffer by function or has a connected pin besides its input and output, a net it drives carries a port, routing or a constant, or has a pin that drives or is bidirectional, a buffer of the tree is fixed, or the buffers drive each other in a loop. One note per reason gives the count of trees and names the first. Severity: note.",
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
        explanation: "`remove_buffers` with `scope = \"all\"` keeps a buffer when the net it drives is on the clock network by the clock propagation of the timer (`OPT0095` has the netlist rules). The note gives the count of buffers and names the first. Severity: note.",
    },
    CodeInfo {
        code: KEPT_CONSTRAINED,
        summary: "buffer trees kept: named by constraints",
        explanation: "`remove_buffers` with `scope = \"all\"` keeps a buffer when it, a pin of it, or the net it drives is named by a constraint command that the constraints keep, such as a path exception, `set_case_analysis`, `set_load`, a design-rule limit or `set_ideal_network`. The objects are found by the resolver of the timer. The note gives the count of buffers and names the first with the command and its line in the constraint file. Severity: note.",
    },
    CodeInfo {
        code: QUERY_UNSUPPORTED,
        summary: "constraint query not supported by the removal of every buffer",
        explanation: "`remove_buffers` with `scope = \"all\"` finds the objects the constraints name with the resolver of the timer. A query that the resolver reports as an error (`-regexp` or `-nocase`, a spent lookup budget, or any other) leaves open which buffers the command names. The message names the command, its line and what the resolver said. The command changes nothing; write the query with wildcard patterns, or use `scope = \"marked\"`. Severity: error.",
    },
    CodeInfo {
        code: KEPT_BUFFERS,
        summary: "buffers kept by a rule of the netlist",
        explanation: "`remove_buffers` with `scope = \"all\"` keeps a buffer on its own when the net it drives carries a port, has routing, is constant or has another driver or a bidirectional pin, or when the buffer is fixed (`OPT0108` and `OPT0109` are the clock network and the constraints, `OPT0102` and `OPT0103` cells that are no plain buffer and loops). One note per reason gives the count of buffers and names the first. Severity: note.",
    },
    CodeInfo {
        code: KEPT_NOT_PLAIN,
        summary: "buffers kept: no plain buffer or no input net",
        explanation: "`remove_buffers` with `scope = \"all\"` keeps a cell of its candidates that is no plain buffer: it has a connected pin besides its input and output, or its input pin is not connected to a net. One note gives the count of cells and names the first. Severity: note.",
    },
    CodeInfo {
        code: KEPT_LOOP,
        summary: "buffers kept: they drive each other in a loop",
        explanation: "`remove_buffers` with `scope = \"all\"` keeps buffers that drive each other in a loop, since no net outside the loop could take over their sinks. One note gives the count of buffers and names the first. Severity: note.",
    },
    CodeInfo {
        code: NO_INSERTED,
        summary: "no inserted buffer",
        explanation: "The design has no instance marked as inserted by a repair step, so the removal has nothing to take out. A design read from a netlist file has no marks: its buffers count as netlist cells. Severity: note.",
    },
    CodeInfo {
        code: CHANGED_MOVES,
        summary: "moves of the changed cells to free sites",
        explanation: "With `legalize_changed`, a pass of `optimize` puts the buffers it inserted and the cells it resized on the nearest free sites; the cells around them may move to make room, or none does when `OPT0056` says the placement fell back. The message gives how many of them moved, the median and the largest move and the cell that moved farthest. Severity: note.",
    },
    CodeInfo {
        code: TOPOLOGY_UNUSED,
        summary: "opt.buffer.topology not used",
        explanation: "`buffer_trees` works on the committed placement and does not read `opt.buffer.topology`; the knob was set to another value than its default. Severity: note.",
    },
    CodeInfo {
        code: SKIP_SHAPE,
        summary: "net skipped: no usable shape",
        explanation: "The net has no driver, has a terminal of no known direction (a bidirectional, internal or unknown pin, or a bidirectional port) or lies in a module the top does not reach. A pass that inserts buffers leaves the net without a tree or buffers; a resize of its driver still runs. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_SEGMENTS,
        summary: "net skipped by rebuffer: several segments or a pin of a lower module",
        explanation: "`rebuffer` builds the tree of a net that lies in one module. A net with more than one module segment, or a segment with a pin of an instance of a lower module, is left as it is. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_PORT_ENTRY,
        summary: "net skipped by rebuffer: a port beside the driver or no usable entry",
        explanation: "`rebuffer` takes as the root of a net its driver pin or a top-level input port. A net with an input or bidirectional port beside its driver, or whose entry is neither, is left as it is. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: SKIP_NO_VERTEX,
        summary: "net skipped by rebuffer: the timer has no vertex for a pin or port",
        explanation: "`rebuffer` reads the places and capacitances of the pins of a net from the timer. A net with a pin or port that the timer has no vertex for is left as it is. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_NO_SITES,
        summary: "root skipped by rebuffer: a buffer of no width in whole sites",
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
        code: HOLD_ROUND_SETUP,
        summary: "hold repair round undone: setup endpoints got worse",
        explanation: "A round of the phase `hold` of `optimize` improved hold but was taken back, with no other round, because at least one setup endpoint had a slack below zero and below its slack at the start of the command (a new violation or a worse one; a setup violation that is not worse never counts, and there is no tolerance). The message gives the count of those endpoints and the worst slack among them, and the row of the round has both. The command goes on to the removal of surplus hold buffers. Severity: note.",
    },
    CodeInfo {
        code: HOLD_ROUND_NO_GAIN,
        summary: "hold repair round undone: no gain",
        explanation: "A round of the phase `hold` of `optimize` did not improve the hold figures strictly (the total negative hold slack, then the worst hold slack, in fixed point) and was taken back. The message gives the figures before and after. The command goes on to the removal of surplus hold buffers. Severity: note.",
    },
    CodeInfo {
        code: HOLD_ROUND_HOLD,
        summary: "hold repair round undone: hold endpoints got worse",
        explanation: "A round of the phase `hold` of `optimize` was taken back because at least one hold endpoint had a slack below zero and below its slack at the start of the command (a new violation or a worse one; there is no tolerance). The message gives the count and the worst slack; the row of the round has both. The command goes on to the removal of surplus hold buffers. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_NO_GAIN,
        summary: "a restructure round was not judged better by the placed timer",
        explanation: "A round of the phase `restructure` of `optimize` covered the regions around the gates within the band of the worst setup slack again, placed the new cells and ran the design-rule repair and the setup repair on the result, and the placed timer did not judge the design better than before the round: the worst setup slack did not rise by more than `opt.repair_timing.wns_band_pct` percent of the shortest clock period, the band inside which the setup repair reads two worst slacks as the same, and the design does not meet its timing (the figures are fixed-point). The whole round, its covers and its repair, is taken back and the rounds end, since the same round would be made again. The message gives the regions and cells of the round, the worst slack before the round, after the covers and after the repair, the total negative slack and the area before and after. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_MET,
        summary: "the worst slack is met at the start of the restructuring",
        explanation: "The worst setup slack of the design on the placed timer is at or above the margin `opt.repair_timing.setup_margin` (0 by default) before any round of the phase `restructure` of `optimize`. No gate is below the margin, so nothing is restructured and the design is as it was. The message gives the worst slack, and the margin when it is above 0. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_ROUND_LIMIT,
        summary: "the round limit ended restructure rounds that still gained",
        explanation: "`opt.restructure.rounds` rounds of the phase `restructure` of `optimize` ran and the last of them was kept. The limit is a cost cap: a round costs one run of the design-rule repair and of the setup repair. The message gives the limit and the worst slack at its end. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_UNDO_FAILED,
        summary: "a restructure round could not be taken back",
        explanation: "A round of the phase `restructure` of `optimize` was not judged better and the database could not undo its transactions. The command fails and takes back the commits it made. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: RESTRUCTURE_RULES,
        summary: "a restructure round was undone for the design rules",
        explanation: "A round of the phase `restructure` of `optimize` made the placed timing better by the rule of the phase, and the nets its covers touched (the nets its regions read and the nets on the pins of the cells the covers made) have more violations of the transition, capacitance and fanout limits after the repair of the round than before the round, or the design as a whole has more (the repair of the round moves sinks to new nets, which the first count does not read). A buffer that a cover took out was needed for a limit. The design-rule repair ran once more behind the setup repair (`OPT0230`) and did not mend the round. The whole round is taken back and the rounds end. The message gives the figures of the round after its setup repair, before that second repair, and both counts, each before the round and after the setup repair. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_RULES_AGAIN,
        summary: "the design-rule repair of a restructure round ran again",
        explanation: "A round of the phase `restructure` of `optimize` runs the design-rule repair and then the setup repair on its covers. The setup repair makes cells larger and moves sinks, and that put a net over a transition, capacitance or fanout limit that held before: after it the nets the covers touched, or the design as a whole, had more violations than before the round, while the timing was better by the rule of the phase. The design-rule repair ran once more on the design and the placed timer judged the round again after it. A round that this repair does not mend is taken back for the design rules (`OPT0167`). The message gives the round and both counts, each after the setup repair and before the round. The note is dropped with a round that is taken back. Severity: note.",
    },
    CodeInfo {
        code: REPAIR_ROUND_KEPT,
        summary: "a repair round after the restructuring was kept",
        explanation: "After its rounds of covers the phase `restructure` of `optimize` runs repair rounds, at most `opt.restructure.repair_rounds`: the design-rule repair and the setup repair run once more on the design as it is, with nothing changed before them. A call of the setup repair ends on the state of its search (the endpoints it left, its stall rounds, its best state), so a new call can gain where the last one stopped. The placed timer judged this round better than the design before it by the rule of a round (the worst slack rose by more than `opt.repair_timing.wns_band_pct` percent of the shortest clock period, or the design meets its timing) and the design has no more design-rule violations, so the round stays and the next one follows. The message gives the round and the worst slack, the total negative slack and the cell area before and after. Severity: note.",
    },
    CodeInfo {
        code: REPAIR_ROUND_NO_GAIN,
        summary: "a repair round after the restructuring was not better and was taken back",
        explanation: "A repair round of the phase `restructure` of `optimize` (the design-rule repair and the setup repair run again on the design the rounds left, `opt.restructure.repair_rounds`) did not raise the worst slack on the placed timer by more than `opt.repair_timing.wns_band_pct` percent of the shortest clock period and the design does not meet its timing. The round is taken back through the journal with the notes of its repairs, so the design is as it was before the round, and the repair rounds end. This is how the repair rounds end on a design where another call of the repair finds nothing. The message gives the figures before the round and those the judge read. Severity: note.",
    },
    CodeInfo {
        code: REPAIR_ROUND_RULES,
        summary: "a repair round after the restructuring added design-rule violations and was taken back",
        explanation: "A repair round of the phase `restructure` of `optimize` (`opt.restructure.repair_rounds`) was better in timing by the rule of a round, but the design had more transition, capacitance or fanout violations after it than before, also after the design-rule repair ran once more (`OPT0259`). The round is taken back through the journal with the notes of its repairs and the repair rounds end. The message gives the figures of the round and both counts. Severity: note.",
    },
    CodeInfo {
        code: REPAIR_ROUND_RULES_AGAIN,
        summary: "the design-rule repair of a repair round ran again",
        explanation: "A repair round of the phase `restructure` of `optimize` runs the design-rule repair and then the setup repair. The setup repair makes cells larger and moves sinks, and that put a net over a transition, capacitance or fanout limit that held before: after it the design had more violations than before the round, while the timing was better by the rule of a round. The design-rule repair ran once more and the placed timer judged the round again after it. A round that this repair does not mend is taken back for the design rules (`OPT0258`). The message gives the round and both counts. The note is dropped with a round that is taken back. Severity: note.",
    },
    CodeInfo {
        code: REPAIR_ROUND_LIMIT,
        summary: "the repair rounds stopped at their limit while still improving",
        explanation: "The repair rounds of the phase `restructure` of `optimize` ran `opt.restructure.repair_rounds` rounds and the last one was kept, so another round might have gained too. The message gives the limit and the worst slack at the end. Raise the knob to let them go on; each round costs about one run of the phase `setup`. Severity: note.",
    },
    CodeInfo {
        code: REPAIR_ROUND_UNDO_FAILED,
        summary: "a repair round after the restructuring could not be taken back",
        explanation: "A repair round of the phase `restructure` of `optimize` (`opt.restructure.repair_rounds`) was not judged better and the database could not undo its transactions. The command fails and takes back the commits it made. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: REPAIR_ROUND_REBUFFERED,
        summary: "a repair round built the buffer trees of the failing roots again",
        explanation: "With `opt.restructure.repair_rebuffer` (the default) a repair round of the phase `restructure` of `optimize` starts with the body of the pass `rebuffer` on the roots below slack 0: the removable buffers below each such root are taken out and the tree is built again for the required time at its driver by the dynamic program, with the cell of the driver chosen with the tree and with no area bound; a root whose tree is already the best keeps it. The design-rule repair and the setup repair of the round follow, and the judge of the round keeps or takes back all of it. The message gives the round, the roots that got a new tree, the buffers taken out and put in, the drivers resized and the change of the buffer area. The note is dropped with a round that is taken back. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_REGIONS_AGAIN,
        summary: "a restructure round runs again on the regions that ended faster",
        explanation: "With `opt.restructure.region_judge` a round of the phase `restructure` of `optimize` that is not kept is not the end of the rounds when some of its regions ended faster and some did not. The delay through a region is the arrival at the driver of its root of least slack less the arrival at the driver of its leaf of least slack, among its nets that are still there, read on the placed timer before the covers and after the repair of the round. The round is taken back and runs once more with the cells of the regions whose delay did not rise as its only gates; that second run is kept or ends the rounds. The note gives the round as it was judged and the number of regions that ended faster, slower and with no read (none of their roots or leaves is left with its times; they count as slower). Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_KEPT_TOTAL,
        summary: "a restructure round was kept for its higher total negative slack",
        explanation: "With `opt.restructure.judge_total` a round of the phase `restructure` of `optimize` is also kept when its worst setup slack did not rise beyond the band of the judge (`opt.repair_timing.wns_band_pct` percent of the shortest clock period) and the design does not meet its timing, but the worst slack after its repair is at most that band below the highest worst slack at the start of a round of the phase and the total negative slack is higher than before the round: the round left the worst endpoint where it was and repaired the paths behind it. The round stays and the next one follows. The band is below the highest worst slack of the phase, so the rounds kept this way never lose more than one band together. The message gives the regions and cells of the round, the worst slack before the round, after the covers and after the repair, the total negative slack and the area before and after. Severity: note.",
    },
    CodeInfo {
        code: REPAIR_ROUND_KEPT_TOTAL,
        summary: "a repair round after the restructuring was kept for its higher total negative slack",
        explanation: "With `opt.restructure.judge_total` a repair round of the phase `restructure` of `optimize` (the design-rule repair and the setup repair run again on the design the rounds left) is also kept when its worst setup slack did not rise beyond the band of the judge and the design does not meet its timing, but the worst slack is at most that band below the highest worst slack at the start of a round of the phase and the total negative slack is higher than before the round, and the design has no more design-rule violations. The round stays and the next one follows. The message gives the round and the worst slack, the total negative slack and the cell area before and after. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_SIZED,
        summary: "a restructure round sized the cells it made",
        explanation: "With `opt.restructure.size_new` a round of the phase `restructure` of `optimize` sizes the cells its covers made in the transaction of their splice, before its repair: each takes the smallest cell of its sizing family that holds `timing.gain_target` at the input capacitance of the pins it drives, the deepest cell first, so a cell reads the size of the cells behind it. The note gives the number of cells whose size changed, the number the round made and the cell area the sizing added. A family with no cell that holds the gain gives its largest. The note is held until the round is judged and dropped with a round that is taken back. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_KEPT,
        summary: "a restructure round was kept",
        explanation: "A round of the phase `restructure` of `optimize` covered the regions around the gates within the band of the worst setup slack again, placed the new cells and ran the design-rule repair and the setup repair on the result, and the placed timer judged the design better than before the round: the worst setup slack rose by more than `opt.repair_timing.wns_band_pct` percent of the shortest clock period, or the design meets its timing. The round stays. The message gives the regions and cells of the round, the worst slack before the round, after the covers and after the repair, the total negative slack and the area before and after. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_FORM_UNCOVERED,
        summary: "regions of a restructure round kept the form of the netlist",
        explanation: "The phase `restructure` of `optimize` covers a region whose cover misses a required time a second time, in its arrival-driven form (the AND trees built again with the latest input nearest the output), and takes the better cover. For the regions this note counts, the arrival-driven form has logic that no usable cell of the libraries implements, so it has no cover and the region has the cover of the form the netlist has. The result is correct; the regions miss a form that could be faster. Check `synth.dont_use` and the cells of the library. The message gives the round and the count of regions. The note stays when its round is taken back: the next run would cover the same regions the same way. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_LEFT_OUT,
        summary: "combinational cells are in no region of the restructuring",
        explanation: "The phase `restructure` of `optimize` takes a cell as a gate of a region by what it is: a combinational library cell whose function it reads, whatever the instance is called. The cells this note counts are combinational logic and are in no region on purpose: a cell marked keep, a cell the RTL instantiates (known from the Bit IR of the session; a netlist read from a file has none, so mark such a cell with `set_dont_touch`), a cell whose function a region does not read (a three-state output, an output that is no truth table of 1 to 6 signal inputs, a signal inout pin), and a cell with a signal input that is not connected. They stay as they are and the regions end at their pins. Sequential cells, tie cells, module instances, pads, macro blocks and cells with no signal output are not counted, and marked cells and nets have `OPT0090`. The message gives the four counts. It comes once per run of the phase. Severity: note.",
    },
    CodeInfo {
        code: REMAP_NO_UNIT,
        summary: "the timing remap has no gate delay for the arrival-driven forms",
        explanation: "The stage `remap` of `synthesize` covers a region whose cover misses a required time also in its arrival-driven forms (`opt.remap_timing.decompose`), with arrivals counted in gate delays: the delay of the smallest usable 2-input AND cell of any phase (else of the inverter) at the reference load. The step model gives no delay above zero for that cell, so each region is covered in the form its cells have only. Check the timing tables of that cell, or set `opt.remap_timing.decompose = none`. Severity: warning.",
    },
    CodeInfo {
        code: REMAP_BOTH_WAYS,
        summary: "a round of the timing remap was run with and without the arrival-driven forms",
        explanation: "A critical round of the stage `remap` of `synthesize` spliced a region in an arrival-driven form (`opt.remap_timing.decompose`). A form is chosen by the times of its own cover, which the timer of the step model does not always confirm, so such a round is run a second time from the same state with no form, and the round with the higher worst slack after its sizing on that timer stays. Two worst slacks within `opt.repair_timing.wns_band_pct` percent of the shortest clock period of each other are a tie, the band inside which the setup repair reads two worst slacks as the same: the round with the smaller area stays then, and the one without the forms on equal areas. The message gives the round, the count of regions in a form, the worst slack and the area of both rounds and which one stays; the round that stays is then judged against the slack before it like any round. A round without the forms that makes no edit is named so, and the round with the forms stays. Nothing to do. Severity: note.",
    },
    CodeInfo {
        code: REMAP_WIDENED,
        summary: "a round of the timing remap changed nothing and the next round reads twice the critical band",
        explanation: "A critical round of the stage `remap` of `synthesize` made no edit because the cover of every region of the band is the cells it has and no cell needs another size, or it did not improve the worst slack under the step model and was undone. The design is as it was before the round, so the same round would be made again. The rounds do not end: the next round takes the gates within a wider epsilon of `map.critical = wns_range` of the worst slack, which gives the cover more gates to work on. It counts against `opt.remap_timing.rounds` and is kept or undone like any round. A kept round puts the band back to its width; at most `opt.remap_timing.widen` rounds in a row run on a band doubled once more each, and with 0 the rounds end on a round that changes nothing. The message gives the round, the worst slack and the factor of the band of the next round. Nothing to do. Severity: note.",
    },
    CodeInfo {
        code: UNIT_SHARED_NOT_BLOCK,
        summary: "a module that several instances share is no block, so the trial of the datapath is timed with copies",
        explanation: "The stage `datapath` times its trial map of a design with blocks that several instances use (`design.block`) as units: the top with its blocks cut, and each block as a design of its own, with the times at the ports exchanged between them. That needs every shared module to be the definition of a block and no block to lie in another block. Here a module that several instances share is no block, so the trial is timed as before, with a copy of each shared module made for the timer. The message names the module. The result is correct; the times of a site in a shared module are the worst over its copies. Mark the module with `design.block` to time it as a unit. Severity: note.",
    },
    CodeInfo {
        code: BLOCK_INSTANCE_EDIT,
        summary: "a plan resizes or clones an instance of a block",
        explanation: "A repair of the top never resizes or clones an instance of a block (an instance whose master is a module): the block is repaired on its own, once, and every instance of it is that one result. A buffer may drive or load the pins of the instance, and a pin of it may move to a new net of its parent. The message names the instance and the edit. This is a defect of the caller. Severity: error.",
    },
    CodeInfo {
        code: BUFFER_UNITS_REFUSED,
        summary: "the stage buffer cannot run on the units of a design with blocks that several instances use",
        explanation: "The stage `buffer` of a design with blocks that several instances use (`design.block`) buffers each block once on a trial placement of its own and the top with each block instance as a footprint, so the instances need no copy. It does that when the trial placement is the topology (`opt.buffer.topology = placed`), no trial placement file is asked for (`def_out`), `opt.buffer.setup` is off and no block lies in another block. The message names the one that is not so. Run `synthesize -from uniquify -to uniquify` first to give each instance of a block a copy of its own. Severity: error.",
    },
    CodeInfo {
        code: BUFFER_UNITS_INPUT_LOAD,
        summary: "the buffering of a block raised the load that the top sees at its input pins",
        explanation: "In the stage `buffer` on the units of a design with blocks that several instances use, the top is buffered first with the loads the blocks had, then each block is buffered once. A buffer or a larger cell at an input of a block can raise the load that the net of the top sees at the pin. The message gives the number of such nets of the top (one for each instance of the block and input bit whose load rose). The design rules of the top are repaired once more with the new loads before the stage ends; a tree built on the first loads is not built again. Severity: note.",
    },
    CodeInfo {
        code: UNIT_NESTED_BLOCK,
        summary: "a block lies in another block, so the trial of the datapath is timed with copies",
        explanation: "The stage `datapath` times its trial map of a design with blocks that several instances use (`design.block`) as units: the top with its blocks cut, and each block as a design of its own. A block that holds another block has no timer of its own with that block cut, so the trial is timed as before, with a copy of each shared module made for the timer. The message names the two blocks. The result is correct; the times of a site in a shared module are the worst over its copies. Severity: note.",
    },
    CodeInfo {
        code: UNIT_FALLBACK,
        summary: "the trial of the datapath could not be timed by block units and is timed with copies",
        explanation: "The stage `datapath` times its trial map of a design with blocks that several instances use as units (the top with its blocks cut, each block as a design of its own, the times at the ports exchanged), but the constraints or the clocks of the design cannot be carried to the blocks, or the exchange of the port times does not settle. The message gives the code of the reason (`TIM0829`, `TIM0830`, `TIM0832`, `TIM0833`, `TIM0835`, `TIM0836` to `TIM0844`, `DB0225` or `DB0232`) and its text. The units are dropped and the trial is timed as before, with a copy of each shared module made for the timer: the times of a site in a block are the worst over its copies. The result is correct; the times are those of a block with no context of its own. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_AGAIN,
        summary: "a restructure round with an arrival-driven form was taken back and is run again without the forms",
        explanation: "A round of the phase `restructure` of `optimize` that spliced a region in an arrival-driven form was not kept after its repair: it was no gain on the placed timer or it added design-rule violations. The round is taken back, covers and repair together, and run once more with every region covered in the form the netlist has only; that second round is kept, or taken back with the rounds ended, by the same rules. The message gives the figures of the round that was taken back and why. The second round costs one more repair of the design rules and the setup timing, so it runs only after a round with a form was taken back. Nothing to do. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_NO_UNIT,
        summary: "the restructuring has no gate delay for the decomposition",
        explanation: "The phase `restructure` of `optimize` orders the inputs of the logic of a region by their arrival before it covers the region, with arrivals counted in gate delays: the delay of the smallest usable 2-input AND cell of any phase (else of the inverter) at the reference load. The cover model gives no delay above zero for that cell, so no region is decomposed and each is covered in the form its cells have. Check the timing tables of that cell. Severity: warning.",
    },
    CodeInfo {
        code: RESTRUCTURE_NO_GATE,
        summary: "a restructure round made no edit",
        explanation: "A round of the phase `restructure` of `optimize` made no edit: no gate was within the band of the worst setup slack (the gates a guard holds are not counted: marked cells, constants, the clock network, cells the hold repair inserted, cells with a fixed place), no region was covered (the message gives the regions found and how many could not be read, needed a buffer the libraries lack or had a cover that reads a constant), or every region has the cells its cover gives. The rounds end without a repair. The round is in the output with the same counts. Severity: note.",
    },
    CodeInfo {
        code: RESTRUCTURE_NO_SLACK,
        summary: "no worst setup slack for the restructuring",
        explanation: "The design has no setup endpoint with a constrained path on the placed timer, so the phase `restructure` of `optimize` has no worst slack to improve. Nothing is restructured and the output says `no_slack`. Severity: note.",
    },
    CodeInfo {
        code: REMAP_NO_GAIN,
        summary: "a remap round did not improve the worst slack",
        explanation: "A round of the stage `remap` of `synthesize` remapped the critical region and sized the cells it touched, and the worst setup slack under the step model was not strictly better than before the round (the figures are fixed-point). The round is taken back. The same round would be made again, so the rounds end, or the next round reads twice the critical band (`OPT0241`, `opt.remap_timing.widen`). The message gives the slack before and after. Severity: note.",
    },
    CodeInfo {
        code: REMAP_MET,
        summary: "the worst slack is met at the start of the remap",
        explanation: "The worst setup slack of the design under the step model of the stage `remap` of `synthesize` is zero or more before any round. There is no critical region, so nothing is remapped and the design is as it was. Severity: note.",
    },
    CodeInfo {
        code: REMAP_ROUND_LIMIT,
        summary: "the round limit ended remap rounds that still gained",
        explanation: "`opt.remap_timing.rounds` rounds were kept and the last of them still improved the worst setup slack. The limit is a cost cap. The message gives the limit and the worst slack at its end. Severity: note.",
    },
    CodeInfo {
        code: REMAP_AREA_UNDONE,
        summary: "the area remap of the stage remap is undone",
        explanation: "The area remap that follows the rounds of the stage `remap` of `synthesize` is kept when the worst setup slack is not worse than before or is still met, and the cell area is smaller. It was not kept: the worst slack ended below both, or no cell area was saved. It is taken back; the cells of the kept rounds stay. The message gives the slack and the area before and after. Severity: note.",
    },
    CodeInfo {
        code: REMAP_UNDO_FAILED,
        summary: "a remap round or the area remap could not be taken back",
        explanation: "A round of the stage `remap` of `synthesize` did not improve the worst slack, or its area remap was not kept, and the database could not undo its transaction. The command fails and takes back the commits it made. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: REMAP_NO_GATE,
        summary: "a remap round made no edit",
        explanation: "A round of the stage `remap` of `synthesize` made no edit: no gate was in the scope, no region was remapped (the message gives the regions found and how many could not be read, needed a buffer the libraries lack or had a cover that reads a constant), or every region was unchanged (its cover is its cells) and there was nothing to size. A leaf net that is a constant of the timer does not stop a region. The rounds end. The round is in the output with the same counts. Severity: note.",
    },
    CodeInfo {
        code: REMAP_NO_SLACK,
        summary: "no worst setup slack for the remap",
        explanation: "The design has no setup endpoint with a constrained path under the step model of the stage `remap` of `synthesize`, so there is no worst slack to improve. Nothing is remapped and the output says `no_slack`. Severity: note.",
    },
    CodeInfo {
        code: REMAP_RECOVER_UNDO_FAILED,
        summary: "a pass of the area recovery could not be taken back",
        explanation: "A pass of the area recovery of the stage `remap` of `synthesize` made the worst slack, the total negative slack or the number of violating endpoints worse, and the database could not undo its transaction. The command fails and takes back the commits it made. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: STAGE_NETS,
        summary: "nets that need more than one stage of the largest buffer",
        explanation: "The tree commands with `select = stage` choose the nets with at least two load terminals that one stage of the largest allowed buffer cannot carry: the load is above the stage-effort bound (`map.gain` or `opt.fanout_gain` times the input capacitance of that buffer), or the load, the worst slew or the fanout breaks a limit of that buffer at `opt.buffer.limit_share`. The note gives the count, the buffer and the ten nets with the largest load: net, sinks, the limit broken, its value and the limit. The rule reads no slack. Severity: note.",
    },
    CodeInfo {
        code: LOGICAL_IGNORES,
        summary: "logical_trees does not read buffer topology and mode",
        explanation: "The pass `logical_trees` builds its trees with every sink at its driver and builds one for each net its `select` rule chooses, so it reads neither `opt.buffer.topology` nor `opt.buffer.mode`. The note names the knobs that were set to another value than their default and are ignored. Severity: note.",
    },
    CodeInfo {
        code: NEGATIVE_RIPPLE,
        summary: "ripple tolerance is negative",
        explanation: "The knob `opt.repair_timing.ripple_ps`, how far an endpoint may end below its floor in the do-no-harm guards, is below 0. Give 0 for the strict guard or a positive value. Severity: error.",
    },
    CodeInfo {
        code: HOLD_NO_MOVE,
        summary: "hold repair found no move",
        explanation: "In a round of the phase `hold` of `optimize` no hold-violating endpoint has a buffer that meets the slew and capacitance limits and leaves its setup slack at or above its floor (the lower of its slack at the start of the command and zero), a register that can be sized, or a data pin that can take a buffer. The message gives the endpoints read and why the others were left out (an endpoint is also left out once a buffer of the command on its pin made an endpoint worse). The command goes on to the removal of surplus hold buffers. Severity: note.",
    },
    CodeInfo {
        code: HOLD_ROUND_LIMIT,
        summary: "hold repair stopped at its round limit",
        explanation: "The phase `hold` of `optimize` reached `max_rounds` (default `opt.repair_timing.hold_rounds`) with hold endpoints below zero. The message gives the worst hold slack, the total and the endpoints left. Severity: warning.",
    },
    CodeInfo {
        code: HOLD_PLACEMENT_LOST,
        summary: "hold repair: no prefix of the rounds survives the placement",
        explanation: "After the phase `hold` of `optimize` placed the buffers it inserted and the cells it resized, a setup endpoint or a hold endpoint was below zero and below its slack at the start of the command, and neither the rounds without the moves on those endpoints nor a prefix of the kept rounds placed without that, so the command took back all its commits. The message gives the count of the harmed endpoints of each kind, the worst slack among them, the placements made and the harmed endpoint of the lowest slack. Severity: warning.",
    },
    CodeInfo {
        code: HOLD_PLACEMENT_PREFIX,
        summary: "hold repair: the placement did harm, a prefix of the rounds stays",
        explanation: "After the phase `hold` of `optimize` placed the cells of all its kept rounds, a setup or hold endpoint was below zero and below its slack at the start of the command. To take back the moves on those endpoints alone (`OPT0306`) did not end it. The command took back the newest rounds by bisection over the prefixes and placed again, and kept the largest prefix whose placement does no harm. The message gives the rounds kept of the total, the placements made and, of the smallest prefix rejected, the harmed endpoint of the lowest slack; the rows of the dropped rounds say `dropped_by_placement`. Severity: note.",
    },
    CodeInfo {
        code: HOLD_PLACEMENT_PART,
        summary: "hold repair: the moves on the endpoints harmed by the placement are taken back",
        explanation: "After the phase `hold` of `optimize` placed the cells of all its kept rounds, a setup or hold endpoint was below zero and below its slack at the start of the command. The moves on those endpoints are taken back, from the latest round on that they can keep without harm, and every other move stays. When that does not end the harm, whole rounds are taken back (`OPT0066`). The message names the endpoint of the lowest slack that the first placement harmed, with its slack, and gives the moves taken back, their endpoints and the placements made. Severity: note.",
    },
    CodeInfo {
        code: HOLD_BAD_ROUNDS,
        summary: "hold repair needs at least one round",
        explanation: "The option `max_rounds` of the pass `repair_hold` (`hold_max_rounds` of the phase `hold` of `optimize`) is 0. Give a value of 1 or more, or leave it out for `opt.repair_timing.hold_rounds`. Severity: error.",
    },
    CodeInfo {
        code: WINDOW_RESULT_ILLEGAL,
        summary: "window result not legal, placed with only the changed cells",
        explanation: "With `legalize_changed`, the placement of the changed cells with the window scope (the cells around them may move) failed or left a placement that is not legal, because the design was not legal apart from the changed cells. The cells were placed again on the nearest free sites with no other cell moving. The message gives the summary of the check or the reason of the failure. Severity: note.",
    },
    CodeInfo {
        code: PASS_START_ILLEGAL,
        summary: "design not legal at the start, passes place with no other cell moving",
        explanation: "With `legalize_changed`, the phase `setup` of `optimize` checks the placement once at its start. The window placement of a pass needs every cell it does not flag to be legal, so when the design is not legal the cells of each pass go to the nearest free sites with no other cell moving. The message gives the summary of the check. It is raised once per command. Severity: note.",
    },
    CodeInfo {
        code: PASS_PLACEMENT_ILLEGAL,
        summary: "placement after the passes that placed their cells is not legal",
        explanation: "With `legalize_changed`, each pass of the phase `setup` of `optimize` places the cells it resized with the window scope on a design that was legal at the start. After the last pass the command builds the placement model of the committed design once and checks it: this error says it differs from the model the passes kept (the message names the first object that differs) or that the placement is not legal (the message gives the summary of the check); only a fault of the placement of the passes can cause either. The command takes back all its commits. Severity: error.",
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
        explanation: "The hold repair takes a round back with the undo of the database and the undo failed. The message gives the reason. The command takes back its other commits. Severity: error.",
    },
    CodeInfo {
        code: REBUFFER_DONE,
        summary: "roots rebuffered, kept and skipped",
        explanation: "`rebuffer` took the buffers out of every net and built a new buffer tree for the best required time at the driver, then recovered area within a floor. The message gives the number of roots rebuffered (a new tree), kept (the old tree won), trees above `opt.buffer.dp_sinks` and how many of those were rebuffered, and the number of nets left out for other reasons (each reason has a note of its own), the buffers out and in, and names the ten largest gains in the slack frame. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_AREA_BOUND,
        summary: "trees held back by the area bound per gain",
        explanation: "`rebuffer` keeps a tree wider than the old tree of a root only when the required time it gains at the root is at least the area bound (`opt.rebuffer.area_bound`, or `opt.repair_timing.stall_area_bound` in the stall step of the setup repair) in unit delays per unit width it adds; the unit is the narrowest usable buffer, its delay driving ten times its own input capacitance at the target slew of the buffer list. The message gives the number of roots where the bound changed the tree kept (a narrower tree, or the old one), the bound in ps per site and the unit buffer. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_NOT_FAILING,
        summary: "roots with slack left as they are",
        explanation: "`rebuffer` ran with `opt.rebuffer.failing_only` on, or as the stall step of the setup repair, and planned only the roots whose slack is below 0. The message gives the number of roots whose slack was 0 or more when their level was read; they keep their trees. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_PORT_NO_DRIVE,
        summary: "input port without a driving cell",
        explanation: "`rebuffer` rebuffers the net of a top-level input port with the limits of its driving cell (`set_driving_cell`). A port without one gives the dynamic program no driver cell, so the net is left as it is. The message gives the count and names the first port. Port buffers are not part of this command. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_OUT_PORT,
        summary: "net keeps its output port",
        explanation: "`rebuffer` leaves the net of a root as it is when that net carries an output port that cannot move to another net: a port of a module that is not the top (a boundary that stays on its net, with a load behind it that the model of the tree does not hold), or a port of the top on a net that a constraint names (a `-through` list of an exception, for one: the timer takes no other constraint that names a net of a port, and the port would leave what names it). Any other output port of the top is a sink of the tree like a pin. The message gives the count and names the first net. Severity: note.",
    },
    CodeInfo {
        code: REBUFFER_DISAGREE,
        summary: "rebuffer tree and removal planner disagree",
        explanation: "`rebuffer` filters the buffers of a tree by the rules of the removal of every buffer, and then asks the removal planner for the strip of exactly those buffers. The planner kept the tree or a buffer of it, so the two rule sets differ. The message names the root and the reason the planner gave. The command takes back all its commits. Severity: error.",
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
        code: ADDER_TRUTH_FAILED,
        summary: "a candidate adder could not be mapped and timed alone",
        explanation: "The stage `datapath` ranks each candidate adder by mapping it alone with the area map of the flow and timing it with the netlist timer. The map, the constraints or the timer failed for one candidate; the message names the candidate, the part that failed and its reason. The step stops with this diagnostic and the design is as it was. Report it with the design and the step knobs. Severity: error.",
    },
    CodeInfo {
        code: ADDER_PROFILE_NO_MODEL,
        summary: "no graph of an arrival profile without a model of the kit",
        explanation: "The stage `datapath` builds prefix graphs for the arrival profile of an adder region that misses a required time with every candidate of the catalogue (`datapath.profile`). The levels of those graphs need the delay of an AND and an XOR cell of the usable library and the delay of one serial step of an adder covered with it, and the library gave none. The regions keep the candidates of the catalogue. The message gives the number of regions and what the library lacks: an AND and an XOR cell of two inputs, or a ripple adder of 32 bits that is slower than one of 16. Severity: note.",
    },
    CodeInfo {
        code: BLOCK_STOP,
        summary: "a buffer tree stopped at a block",
        explanation: "A block is a fixed boundary: no step adds, removes or changes its ports. A buffer tree or a repair plan of the stage `buffer` or of the design-rule and setup repair would have needed a new port on a block module (a punched port, to serve loads on the other side of its boundary), so it stopped at the block: the tree stays on its side of the boundary and the loads behind the ports keep their nets. The message gives the number of nets that stopped and the first block modules. Severity: note.",
    },
    CodeInfo {
        code: ADDER_SERIAL,
        summary: "adder regions built as serial adders",
        explanation: "The stage `datapath` ranks the serial adder (a carry chain, one full adder a bit) with the prefix adders of every adder region (`datapath.serial`). A region takes it when it is the smallest candidate, saves at least `datapath.serial_min_gain` of the area of its choice among the other candidates, and its results keep, with it, at least `datapath.serial_margin` of the longest clock period as slack: in the ranking, by its slack in the trial map less the cost of the move, and after the cost of the regions that move to a slower adder in front of its operands. The message gives the regions that took the serial adder, the least slack one of them keeps in the ranking, the slack asked for with the share and the period, and the regions whose serial adder meets every required time with less slack or saves less area, which keep a prefix adder. Severity: note.",
    },
    CodeInfo {
        code: ADDER_SERIAL_NO_PERIOD,
        summary: "no serial adder without a clock period",
        explanation: "The stage `datapath` takes the serial adder of a region only with a margin that is a share of the longest clock period (`datapath.serial_margin`). The constraints have no clock with a period, so there is no margin and no region is offered the serial adder; the prefix adders are ranked as with `datapath.serial` off. Severity: note.",
    },
    CodeInfo {
        code: ADDER_PROFILE_TOO_WIDE,
        summary: "no graph of an arrival profile for a wide adder",
        explanation: "The stage `datapath` builds prefix graphs for the arrival profile of an adder region that misses a required time with every candidate of the catalogue (`datapath.profile`). The search for those graphs grows faster than the width of the adder, so a region of more live positions than `datapath.profile_max_width` gets none and keeps the candidates of the catalogue. The message gives the number of such regions, the first of them and its positions. Severity: note.",
    },
    CodeInfo {
        code: DRV_NO_PROGRESS,
        summary: "design-rule repair gave a segment up",
        explanation: "The design-rule repair walks a net from its loads to its driver and puts a repeater wherever the wire so far breaks a limit. At a place where two repeaters in a row (`STALL_LIMIT`) did not shrink the load behind them, it gave the segment up: the strongest buffer drives its own input pin and the wire in front of it no better than the driver does. The net keeps its violation. The message gives the count of such segments, the first net and the figures of the first: the drive slew of a repeater pin and the slew budget of the segment. Raise the limit of the net, or use a stronger buffer in `opt.buffers`. Severity: warning.",
    },
    CodeInfo {
        code: DRV_LIMIT_BELOW_BUFFER,
        summary: "a design-rule limit is below what a buffer meets",
        explanation: "A load pin of a net has a transition limit below the best slew any buffer of the list gives at that load, or a driver has a capacitance limit below the smallest input capacitance of a buffer. No repeater can bring such a net within its limit. The repair still sizes the driver and buffers the net as far as the limits allow. The message gives the count of such limits, the first net, its limit and the least a buffer gives. Check the constraints and the library limits of the net. Severity: warning.",
    },
    CodeInfo {
        code: DRV_SUMMARY,
        summary: "design-rule repair summary",
        explanation: "The summary of the design-rule repair: the nets it repaired, the buffers it inserted, the drivers it resized, the nets it left, by reason (a load in another module of the net, a marked object), with the first net of each, and the violations of slew, capacitance and fanout by the timer before and after. Severity: note.",
    },
    CodeInfo {
        code: UNTIMED_SINKS,
        summary: "sinks with no required time",
        explanation: "The tree step found sinks of the net that no constrained setup or hold path reaches (the timer has no slack for them: an asynchronous pin whose recovery and removal checks have no launch, a pin behind a false path, a pin that reaches no endpoint). A cluster with none of the timed sinks of the net is sized by the capacitance, transition and fanout limits of the largest buffer, not by the gain `opt.fanout_gain`. The message names the net, the count of such sinks and of all its sinks, and the fanout bound of those clusters with its source: the limit of the largest buffer or `opt.max_fanout`, or, with neither, the built-in bound of the trees for untimed sinks (50). Set `set_max_fanout` or `opt.max_fanout` to choose it. Severity: note.",
    },
    CodeInfo {
        code: TIMING_TREES,
        summary: "nets in the tree regime of the step model",
        explanation: "With `opt.buffer.timing_trees` the tree step also takes every net whose pin load is above the load at which the step model of the remap (gain mode, `timing.gain_target`) prices it as an ideal buffer tree, when the late slack of one of its sinks is below `opt.critical_slack` and the step model misses the setup target (its worst slack is below zero, the start rule of the remap); a design whose target the step model meets takes none, and the count is 0. Such a net gets a tree for the required times of its sinks: when its worst sink is near the worst slack of the design (`map.critical_range`) its driver keeps no more pin load than the model priced, the sinks within one buffer delay of the most critical one stay near the root, and the other clusters take the buffer of least area within the limits, as every cluster does. The message gives the count of such nets, the target gain, and how many of them took a tree; the others are left out for the reasons the tree step counts (clock, constant, fixed and other nets). Severity: note.",
    },
    CodeInfo {
        code: GAIN_TREES,
        summary: "nets above the target gain or the fanout bound",
        explanation: "With `opt.buffer.gain_trees` the tree step takes every net whose driver pin has a slack below `opt.critical_slack` in the step model of the remap (it misses its required time there) and whose pin load is above `timing.gain_target` times the gain unit of the largest cell of the sizing family of its driver, so that no size of the driver holds the target gain, or that has more than `opt.buffer.gain_fanout` sinks, when the step model of the remap misses the setup target (its worst slack is below zero); a design whose target the step model meets takes none, and the message says so. Such a net gets a tree for the required times of its sinks: its driver keeps no more pin load than that load and, like every buffer of the tree, no more fanout than `opt.buffer.gain_fanout`; each level keeps the most critical sinks on its input net, as many as fit there with the buffer inputs of the others, and each cluster of the others takes the buffer of least area within the limits. A net whose driver has no size to hold a gain with (an input port of the top) is taken by the count of its sinks alone. The message gives the count of such nets, the target gain, the fanout bound and how many of them took a tree; the others are left out for the reasons the tree step counts (clock, constant, fixed and other nets). Severity: note.",
    },
    CodeInfo {
        code: DRV_FALLBACK_FANOUT,
        summary: "drivers got the fallback fanout limit",
        explanation: "The design-rule repair gives a driver that has no fanout limit from the constraints (`set_max_fanout`) or the library (`max_fanout`, `default_max_fanout`) a fallback limit: `opt.max_fanout` when it is above 0. The message gives the count of such drivers at the start of the run and the value. With `opt.max_fanout` at 0 there is no fallback limit and no such note: the fanout of such a driver is not checked, and the summary `OPT0130` says so. Set `set_max_fanout` or `opt.max_fanout` to choose the limit. Severity: note.",
    },
    CodeInfo {
        code: RECOVERY_SUMMARY,
        summary: "area recovery summary",
        explanation: "The summary of the pass `recover_area` (the phase `recovery` of `optimize`): the cells it took down in size, the size steps and the passes, the cell area and the worst setup slack after and before, the cells above the least area of their family and how many of them the guards held (a fixed place, a cell the hold repair inserted, the clock network, a `set_dont_touch` mark), the steps refused by a design rule of the nets around the cell, by the setup slack of an endpoint of the cone of the step and by the timer after their commit, and why the passes ended: a pass took no cell, or the pass limit `opt.recovery.max_passes`. Severity: note.",
    },
    CodeInfo {
        code: RECOVERY_PASS_LIMIT,
        summary: "area recovery stopped at its pass limit",
        explanation: "The pass `recover_area` ran `opt.recovery.max_passes` passes and the last one still took cells down, so more passes may take more area back. The message gives the limit and the size steps of the last pass. Raise `opt.recovery.max_passes` to go on. Severity: note.",
    },
    CodeInfo {
        code: RECOVERY_PART_UNDONE,
        summary: "parts of a recovery pass were taken back",
        explanation: "The pass `recover_area` commits the steps of a pass together and then reads the timer. A part of the cells of a pass was taken down together and the timer judged the result worse than before: the worst setup slack fell below the smaller of its value before and the setup margin, the total slack below the margin or the number of endpoints below it grew, the nets around the cells break a design rule that held before, or a hold endpoint below zero is below its slack at the start of the phase by more than `opt.repair_timing.ripple_ps`. Such a part was taken back. The cells next to what got worse (the endpoints that lost slack, the new design-rule violations, the harmed hold endpoints) were tried apart from the other cells of the part; a part for which this names no cell or more than half of the cells was tried again as two halves. This goes on down to one cell; a cell that is worse alone is left out of the later passes. A part that one cone of its steps already shows to be worse is counted as taken back without a commit. The note comes once for a pass with such a part: it gives the pass, the number of parts taken back, the cells of the pass, the largest part taken back with its reason, the cells kept, the cells left out, the commits, the cones before a commit and the parts split by what got worse. Severity: note.",
    },
    CodeInfo {
        code: RECOVERY_UNDO_FAILED,
        summary: "area recovery could not take a part back",
        explanation: "The pass `recover_area` could not take back a part of a pass that the timer judged worse. The pass fails and the command takes back its earlier commits. The message gives the error of the database. Severity: error.",
    },
    CodeInfo {
        code: SIZING_PASS,
        summary: "setup sizing pass",
        explanation: "One pass of the pass `size_setup`, which the phase `setup` of `optimize` runs after its search at the stage `placed`: the endpoints below the setup margin, the resizes offered to the cells on their worst paths and to the loads of the nets of those paths, the offers a design rule refused, the offers with an estimated gain, the cones the timer was asked for, the resizes picked, how many the timer kept and in how many parts, the parts taken back, the timer syncs, the area added and the worst and the total negative setup slack before and after. Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: SIZING_SUMMARY,
        summary: "setup sizing summary",
        explanation: "The summary of the pass `size_setup`: the passes, the resizes kept, the area added, the worst and the total negative setup slack before and after, and why the passes ended (a pass kept no resize, a pass found no resize, no endpoint is below the margin, `opt.sizing.max_passes` passes ran, or every resize was taken back after the placement of the resized cells). Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: SIZING_UNDO_FAILED,
        summary: "setup sizing could not take a part back",
        explanation: "The pass `size_setup` could not take back a part of a pass that the timer judged worse. The pass fails and the command takes back its earlier commits. The message gives the error of the database. Severity: error.",
    },
    CodeInfo {
        code: SIZING_PLACED_WORSE,
        summary: "setup sizing taken back after its placement",
        explanation: "With `legalize_changed`, the pass `size_setup` places the cells it resized on free sites after its passes (the cells around them may move to make room) and reads the timer again. This note says the placed result did not keep the gain against the state before the sizing (the total negative slack is not higher, the worst slack is lower, a design-rule violation around the cells is new, the design has more design-rule violations or a hold endpoint is harmed), so every resize and the placement were taken back and the design is as it was before the sizing. The message gives the figures after the placement, before it and before the sizing. Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: SIZING_PLACE_FAILED,
        summary: "setup sizing taken back, its cells could not be placed",
        explanation: "With `legalize_changed`, the pass `size_setup` places the cells it resized on free sites after its passes. This note says that placement failed (for example a larger cell found no free site), so every resize was taken back and the design is as it was before the sizing. The message gives the number of cells and the error of the placement. Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: SIZING_PLACE_UNDO_FAILED,
        summary: "setup sizing could not be taken back after its placement",
        explanation: "With `legalize_changed`, the pass `size_setup` could not take back its resizes and the placement of their cells after the placed result did not keep the gain. The pass fails and the command takes back its earlier commits. The message gives the error of the database. Severity: error.",
    },
    CodeInfo {
        code: BAND_SPLIT_PLACED,
        summary: "band sizing splits no net in a step that places its cells",
        explanation: "With `opt.sizing.band_isolate` the pass `size_band` offers the nets of the worst paths of the band a split: the sinks above the band go behind a new buffer. The buffer is put where its plan says, at the driver, not on a site. This note says the step places the cells it changes (`legalize_changed`), so no net is split and only cells are resized. Run the step without `legalize_changed` and legalise after it to get the splits. Severity: note.",
    },
    CodeInfo {
        code: BAND_NO_WIDTH,
        summary: "band sizing has no band",
        explanation: "The pass `size_band` works on the endpoints within `opt.sizing.band_pct` percent of the shortest clock period above the worst setup slack. This note says that width is 0: the knob is 0, or no clock of the constraints has a finite period. No endpoint is in such a band, so the pass sizes no cell and the design is as it was. Set `opt.sizing.band_pct` above 0, or turn `opt.sizing.band` off. Severity: note.",
    },
    CodeInfo {
        code: BAND_NO_SLEW_BOUND,
        summary: "band sizing has no slew bound",
        explanation: "With `opt.sizing.band_slew` the pass `size_band` counts the slew above a bound at the pins of the worst paths of the band against a move. The bound is the target slew of the buffers of the library: each buffer of the pruned buffer list drives ten times its input capacitance. This note says the library gives no buffer such a slew, so the pass runs with no slew bound. Give the library a buffer the passes may use, or turn the knob off. Severity: note.",
    },
    CodeInfo {
        code: BAND_UNDO_FAILED,
        summary: "band sizing could not take a part back",
        explanation: "The pass `size_band` could not take back a part of a pass that the timer judged worse. The pass fails and the command takes back its earlier commits. The message gives the error of the database. Severity: error.",
    },
    CodeInfo {
        code: BAND_PLACED_WORSE,
        summary: "band sizing taken back after its placement",
        explanation: "With `legalize_changed`, the pass `size_band` places the cells it resized on free sites after its passes (the cells around them may move to make room) and reads the timer again. This note says the placed result did not keep the gain against the state before the sizing (the worst slack is not higher and the total negative slack is not higher at an equal worst slack, a design-rule violation around the cells is new, the design has more design-rule violations or a hold endpoint is harmed), so every resize and the placement were taken back and the design is as it was before the sizing. The message gives the figures after the placement, before it and before the sizing. Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: BAND_PLACE_FAILED,
        summary: "band sizing taken back, its cells could not be placed",
        explanation: "With `legalize_changed`, the pass `size_band` places the cells it resized on free sites after its passes. This note says that placement failed (for example a larger cell found no free site), so every resize was taken back and the design is as it was before the sizing. The message gives the number of cells and the error of the placement. Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: BAND_PLACE_UNDO_FAILED,
        summary: "band sizing could not be taken back after its placement",
        explanation: "With `legalize_changed`, the pass `size_band` could not take back its resizes and the placement of their cells after the placed result did not keep the gain. The pass fails and the command takes back its earlier commits. The message gives the error of the database. Severity: error.",
    },
    CodeInfo {
        code: BAND_NO_SPLIT_BUFFER,
        summary: "band sizing has no buffer for a split",
        explanation: "With `opt.sizing.band_isolate` the pass `size_band` moves the sinks above the band of a net of a worst path behind a new buffer, the smallest of the pruned buffer list that meets the target slew of the buffers on those sinks. This note says the library gives the passes no such buffer or no target slew, so no net is split and only cells are resized. Give the library a buffer the passes may use (`opt.buffers`, `synth.dont_use`), or set the knob to 0. Severity: note.",
    },
    CodeInfo {
        code: BAND_SIZING_PASS,
        summary: "band sizing pass",
        explanation: "One pass of the pass `size_band`, which the phase `setup` of `optimize` runs before its search at the stage `placed` with `opt.sizing.band`: the endpoints in the band of the worst setup slack (below its top, `opt.sizing.band_pct` percent of the shortest clock period above the worst slack), the moves offered to the cells on their worst paths and to the loads of the nets of those paths (a resize, or the resizes of a driver and its sink together), the moves a design rule refused, the moves with an estimated gain, the cones the timer was asked for, the moves picked, how many resizes the timer kept and in how many parts, the parts taken back, the timer syncs, the area added and the worst and the total negative setup slack before and after. Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: BAND_SIZING_SUMMARY,
        summary: "band sizing summary",
        explanation: "The summary of the pass `size_band`: the passes, the resizes kept, the area added, the worst and the total negative setup slack before and after, and why the passes ended (a pass kept no resize, a pass found no move, no endpoint is below the setup margin, `opt.sizing.band_passes` passes ran, a pass raised the worst slack by less than `opt.sizing.band_min_gain_pct` percent of the shortest clock period, the band has no width, or every resize was taken back after the placement of the resized cells). With a slew bound it also gives the bound and the slew above it at the pins of the worst paths. Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: JOINT_SIZING_PASS,
        summary: "joint sizing iteration",
        explanation: "One iteration of the pass `size_joint`, which `optimize` runs at the stage `placed` with `opt.sizing.joint` after the last of its phases `setup` and `restructure`: the vertices of the critical zone (on a path to an endpoint within `opt.sizing.joint_zone_pct` percent of the shortest clock period of the worst setup slack), its cells that may be resized, the cells that took another member of their size family in the sweep, the members with a lower cost that a design rule refused and those that would make a pin later by more than its share of its margin (`opt.sizing.joint_margin_share`), the area added, and what the placed timer says after the one commit of the iteration: the worst and the total negative setup slack, the design-rule violations of the design and the hold endpoints harmed, and whether that state is the best one so far. An iteration may end worse than the one before it: the pass ends on its best state. Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: JOINT_SIZING_SUMMARY,
        summary: "joint sizing summary",
        explanation: "The summary of the pass `size_joint`: the iteration whose state the design ends on (0 is the state at the start, so nothing changed), the number of iterations, the cells that have another member of their size family than at the start, the area added, the worst and the total negative setup slack before and after, and why the iterations ended (the best state stopped changing, a sweep changed no cell, `opt.sizing.joint_passes` iterations ran, no endpoint is below the setup margin, or the zone holds no cell to size). Nothing needs to be done. Severity: note.",
    },
    CodeInfo {
        code: JOINT_UNDO_FAILED,
        summary: "joint sizing could not go back to its best state",
        explanation: "The pass `size_joint` commits one set of resizes per iteration and goes back through the journal to the best state it saw. That step back failed. The pass fails and the command takes back its earlier commits. The message gives the error of the database. Severity: error.",
    },
    CodeInfo {
        code: JOINT_SIZING_PLACED,
        summary: "joint sizing does not run in a step that places its cells",
        explanation: "The pass `size_joint` changes many cells in an iteration and reads the timer with each cell at the place of the cell it replaces. With `legalize_changed` the step places every changed cell on a free site, which the pass does not do, so it did not run and the design is as the phases before it left it. Run `optimize` without `legalize_changed` and legalise afterwards, or turn `opt.sizing.joint` off. Severity: note.",
    },
    CodeInfo {
        code: RECOVERY_UNTIMED,
        summary: "area recovery found no timed endpoint",
        explanation: "The pass `recover_area` takes cells down in size under the required times of the setup endpoints. The design has no timed setup endpoint (no clock, or no constrained path), so there is no required time to recover under, and the pass changed nothing. Constrain the design first. Severity: note.",
    },
    CodeInfo {
        code: RECOVERY_FOOTPRINT,
        summary: "area recovery passed over members that do not fit the footprint",
        explanation: "The pass `recover_area` places no cell: a smaller cell stands where the cell it replaces stood. In a step that keeps the placement legal (`legalize_changed` of `optimize`) it therefore takes only a member of the size family that fits the footprint of the cell: the same site and height, a width that is no larger and the same supply on its lower and on its upper edge. In this library a member of less area can be wider, taller or on other rows, so for some cells the nearest member of less area was passed over and the nearest one that fits was offered instead. The message gives the number of those cells at the start of the pass, how many of them have no smaller member that fits and stay as they are, and the first such cell with its cell type and the member passed over. To offer every member, run `optimize` without `legalize_changed` and legalise afterwards. Severity: note.",
    },
    CodeInfo {
        code: BUFFER_RECOVERY_SUMMARY,
        summary: "buffer recovery summary",
        explanation: "The summary of the pass `recover_buffers` (in the phase `recovery` of `optimize`, before the pass `recover_area`): the buffers it took out, the passes and the commits, the cell area and the worst setup slack before and after, the plain buffers it looked at, those the guards held (the clock network, a `set_dont_touch` mark, an object a constraint names, a fixed place, a rule of the netlist such as a port on the net the buffer drives), those the filter of the last pass held back and so did not try (a setup slack below the margin at the output pin, loads that do not fit `opt.max_fanout` on the driver in front, no timing for the buffer), those the removal planner kept in a part, those left because their removal alone was worse on the timer, and why the passes ended. These counts and the buffers taken out add up to the plain buffers. A buffer goes only when the placed timer is no worse without it: the setup figures below `opt.repair_timing.setup_margin`, the design rules on the nets around it and the hold endpoints. Severity: note.",
    },
    CodeInfo {
        code: BUFFER_RECOVERY_LEFT,
        summary: "buffers stay because their removal was worse on the timer",
        explanation: "The pass `recover_buffers` takes the buffers of a pass out in one commit and then reads the timer. A part of them was taken out together and the timer judged the result worse (a setup figure below the margin, a new design-rule violation on the nets around them, or a harmed hold endpoint), so the part was taken back and searched: the buffers next to what got worse apart from the others, or in halves, down to one buffer. A buffer whose removal is worse alone stays and is not tried again in this run. The message gives the pass, the parts taken back, the size of the largest with the reason, the buffers that went in smaller parts, the buffers that stay and the commits. Nothing to do: the buffers that stay are needed where they are. Severity: note.",
    },
    CodeInfo {
        code: BUFFER_RECOVERY_UNTIMED,
        summary: "buffer recovery found no timed endpoint",
        explanation: "The pass `recover_buffers` takes a buffer out when the setup endpoints are no worse without it. The design has no timed setup endpoint (no clock, or no constrained path), so there is nothing to judge a removal by, and the pass changed nothing. Constrain the design first, or use `remove_buffers` to take buffers out with no timing judgement. Severity: note.",
    },
    CodeInfo {
        code: BUFFER_RECOVERY_UNDO_FAILED,
        summary: "buffer recovery could not take a part back",
        explanation: "The pass `recover_buffers` could not take back a part of a pass that the timer judged worse. The pass fails and the command takes back its earlier commits. The message gives the error of the database. This is a bug: please report it with the design. Severity: error.",
    },
    CodeInfo {
        code: BUFFER_RECOVERY_PASS_LIMIT,
        summary: "buffer recovery stopped at the pass limit",
        explanation: "The pass `recover_buffers` ran `opt.recovery.max_passes` passes and the last one still took buffers out, so more passes may take more. The message gives the limit and the buffers of the last pass. Raise `opt.recovery.max_passes` to go on. Severity: note.",
    },
    CodeInfo {
        code: BUFFER_MOVE_NO_DELAY,
        summary: "buffer with no delay for an output edge",
        explanation: "The buffer move of the setup repair rates a buffer by its delay at a load, for the rising and for the falling output edge. The library has no delay of this buffer for one of them (its timing arc has no delay table for that edge), so the move cannot rate a net with it and the pass fails, when it makes the list of its buffers or at the first net whose search asks for that delay. The message names the cell and the edge. Take the cell out of the buffer list with `opt.buffers` or `synth.dont_use`. Severity: error.",
    },
    CodeInfo {
        code: PHASE_PARAM_UNUSED,
        summary: "optimize parameter of a phase that does not run",
        explanation: "`optimize` was given `unbuffer_scope` without the phase `unbuffer`, or `trees_select` without the phase `trees`, so the value would change nothing. The message names the parameter and its phase. Name the phase in `phases`, or leave the parameter out. Severity: error.",
    },
    CodeInfo {
        code: LOGICAL_NO_REPAIR,
        summary: "design rules not repaired on a logical topology",
        explanation: "The stage `buffer` repairs the design rules that are left after its trees with the pass `repair_design` on the trial placement, and `opt.buffer.topology = logical` makes no trial placement, so the pass has no wire to read. The trees are built and the violations stay. Use `opt.buffer.topology = placed` to repair them. Severity: warning.",
    },
    CodeInfo {
        code: LOGICAL_NO_SETUP,
        summary: "setup not repaired on a logical topology",
        explanation: "With `opt.buffer.setup` the stage `buffer` ends with the setup repair on its trial placement, and `opt.buffer.topology = logical` makes no trial placement, so the setup repair does not run and the output `setup` is empty. Use `opt.buffer.topology = placed` to run it. Severity: warning.",
    },
    CodeInfo {
        code: STAGE_CHOSEN,
        summary: "optimize chose its stage from the state of the design",
        explanation: "`optimize` was given no `stage` and no `phases`, so it read the point of the flow from the design: a built clock tree is `post_cts`, a placement that is legal is `legal`, any other placement is `placed`. The message names the stage, the phases it runs, the facts it read and whether the cells the phases change are placed on free sites (`legalize_changed`, taken from the legality of the design when it is not given). The first placement of a flow, which is coarse, has the same state as the last global placement: it is `stage = coarse` and is never chosen. Severity: note.",
    },
    CodeInfo {
        code: STAGE_ROUTED,
        summary: "optimize has no stage for a design with a global route",
        explanation: "`optimize` was given no `stage`, and the design has a global route. The phases change cells and nets, which drops the route, and the point of the flow after routing has its own repair (`route.repair_setup`). Name `stage` to run the phases on the design and drop the route, or repair the routed design. Severity: error.",
    },
    CodeInfo {
        code: STAGE_TREE_STALE,
        summary: "optimize has no stage for a design with a dropped clock tree",
        explanation: "`optimize` was given no `stage`, and the design has the record of a clock tree that is not live: a placement step moved cells after the tree was built and dropped it. The design is neither before nor after the clock tree, so the stage cannot be read from it. Build the clock tree again, or name `stage`. Severity: error.",
    },
    CodeInfo {
        code: PHASES_EMPTY,
        summary: "optimize has no phase to run",
        explanation: "`optimize` was given `phases = []`, so it would change nothing. Leave `phases` out to run the preset of `stage`, or name at least one of `unbuffer`, `trees`, `design_rules`, `rebuffer`, `setup`, `hold` and `recovery`. Severity: error.",
    },
    CodeInfo {
        code: DRV_CLAMP_CHECK,
        summary: "forward clamp self-check mismatch",
        explanation: "With `run.self_check` on, the incremental forward slew clamp state of `repair_design` differed from a fresh rebuild at a live vertex at or below the wave level bound. This is a bug in the tool, not in the input. Severity: error.",
    },
    CodeInfo {
        code: REBUFFER_RESIZED,
        summary: "drivers resized by rebuffer",
        explanation: "`rebuffer` chooses the cell of a driver together with its buffer tree: a larger driver can make a tree with fewer buffers meet the floor, or a smaller one can do with the same slack, and the pair of least area that meets the slack target is kept, as long as the net in front of the driver stays above the target with the larger input capacitance. The message gives the number of drivers that got another cell and names the first by instance. Drivers that `set_dont_touch` marks, input ports and cells with no other size keep their cell. Severity: note.",
    },
    CodeInfo {
        code: DRV_LEFT_OVER,
        summary: "nets still break a limit after the design-rule repair",
        explanation: "The design-rule repair ends with nets that still break a slew, capacitance or fanout limit: it read each of them again after its edits and made no gain, so no move is left (the strongest cell of the size list and buffers on the wire do not meet the limit); a driver too weak for its input slews is the usual cause, and so is a port load that stays on the driver because no repeater can go in front of the port (two output ports on one net). The note OPT0130 counts the violations. Severity: warning.",
    },
    CodeInfo {
        code: DRV_BUFFER_UNCLASSIFIED,
        summary: "buffers with no family kept out of the design-rule repair",
        explanation: "The design-rule repair puts only the buffers of the data family on a net: the family of a buffer is its Liberty `cell_footprint`, and the data family is the footprint that the most buffers of the list have, so clock buffers and delay cells, which have their own footprint, stay off data nets. A buffer with no `cell_footprint` in a library that gives its other buffers one cannot be put in a family. It is kept out of the list. The message gives the number of such buffers and names the first three. To use one, name the buffers in `opt.buffers`; a list with one family, or with no footprint at all, is taken as it is. Severity: note.",
    },
    CodeInfo {
        code: DRV_NO_BUFFER_FAMILIES,
        summary: "the library gives its buffers no family",
        explanation: "The design-rule repair tells the plain buffers from the clock buffers and delay cells of a library by the Liberty `cell_footprint` of each (see `OPT0170`). No buffer of the list has one, so the library does not tell its families apart and every buffer of the list may be put on a data net. The message gives the number of buffers. Keep a family out with `synth.dont_use` or name the buffers in `opt.buffers`. Severity: note.",
    },
    CodeInfo {
        code: DRV_BUFFER_OTHER_FAMILY,
        summary: "buffers of another family kept out of the design-rule repair",
        explanation: "The design-rule repair puts only the buffers of the data family on a net: the Liberty `cell_footprint` that the most buffers of the list have (see `OPT0170`). The buffers of every other footprint, such as clock buffers and delay cells, are kept out of the list. The message gives their number and names the first three. To use them, name the buffers in `opt.buffers`: a list with one footprint is taken as it is. Severity: note.",
    },
    CodeInfo {
        code: DRV_BUFFER_FAMILY_PER_SIZE,
        summary: "the buffer footprints name one size each",
        explanation: "The design-rule repair takes the Liberty `cell_footprint` of a buffer as its family (see `OPT0170`). In this library every cell of the footprint that the most buffers have has the same area, so a footprint names one size and not a family of sizes; choosing one would leave the repair a single size. No buffer is kept out for its footprint and every buffer of the list may be put on a data net. The message gives the number of buffers. Keep a family out with `synth.dont_use` or name the buffers in `opt.buffers`. Severity: note.",
    },
    CodeInfo {
        code: DRV_LEFT_LATE,
        summary: "nets moved over a limit after the design-rule repair read them",
        explanation: "The design-rule repair reads the nets from the outputs to the inputs. These nets were within their limits when it read them and break one at the end: an edit made after it (a buffer that gave their loads another slew, a legalised cell that moved a wire) moved them over. The repair does not read them again, as the published repair does not: a resize to fix one loads the nets in front of it. Severity: warning.",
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
                craft_api::diag::Severity::Error => "error",
                craft_api::diag::Severity::Warning => "warning",
                craft_api::diag::Severity::Note => "note",
            };
            let want = format!("Severity: {word}.");
            assert!(c.explanation.ends_with(&want), "{name}");
            assert_eq!(c.explanation.matches("Severity:").count(), 1, "{name}");
        }
        assert_eq!(CODES.len(), 196);
    }
}
