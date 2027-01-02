//! The diagnostic codes of this crate, and the list of all code tables.

use craft_api::command::CrateCodes;
use craft_api::diag::{Code, CodeInfo};

/// The codes of the timing commands that a bad request of the viewer raises: a request the caller
/// can change (a name that is no pin or clock, a page or a walk above the limit).
pub use sc_timing::codes::{
    QUERY_NO_CLOCK, QUERY_NO_PIN, QUERY_PAGE_LIMIT, QUERY_SCAN_LIMIT, QUERY_WALK_LIMIT,
};

/// The selected store does not support recovery baselines.
pub const RECOVERY_UNSUPPORTED: Code = Code::error("APP1101");
/// A recovery baseline identity is not owned by this store.
pub const RECOVERY_OWNERSHIP: Code = Code::error("APP1102");
/// Interactive history policy has a zero or unrepresentable bound.
pub const HISTORY_POLICY: Code = Code::error("APP1103");
/// Interactive execution has no trusted accepted seed.
pub const INTERACTIVE_UNAVAILABLE: Code = Code::error("APP1104");
/// An assembled interactive step has an invalid boundary or reserved path.
pub const INTERACTIVE_STEP: Code = Code::error("APP1105");
/// Accepted-command recovery failed.
pub const COMMAND_RECOVERY: Code = Code::error("APP1106");
/// The explicit interactive history policy selected at startup.
pub const HISTORY_POLICY_NOTE: Code = Code::note("APP1107");
/// The checked Session recovery identity counter is exhausted.
pub const RECOVERY_SEQUENCE: Code = Code::error("APP1108");
/// The accepted record metadata allocation could not be reserved.
pub const HISTORY_RESERVATION: Code = Code::error("APP1109");
/// An interactive replay record cannot be encoded.
pub const HISTORY_RECORD_ENCODE: Code = Code::error("APP1124");
/// An enabled Session history cannot replace its explicit policy.
pub const HISTORY_POLICY_CHANGED: Code = Code::error("APP1111");
/// Store replacement would discard a persistent Session ownership lifetime.
pub const SESSION_STORE_LIFETIME: Code = Code::error("APP1112");
/// Interactive options name a different constructor build.
pub const REPLAY_BUILD_MISMATCH: Code = Code::error("APP1113");
/// Interactive options name worker pins that will not execute.
pub const REPLAY_WORKERS_MISMATCH: Code = Code::error("APP1114");
/// A command changed design state across a read-only execution boundary.
pub const QUERY_CHANGED_READ_ONLY: Code = Code::error("APP1115");

/// No accepted command can be undone.
pub const ACTION_NOTHING_TO_UNDO: Code = Code::error("APP1116");
/// No accepted command can be redone.
pub const ACTION_NOTHING_TO_REDO: Code = Code::error("APP1117");
/// The command is not certified undoable.
pub const ACTION_NON_UNDOABLE: Code = Code::error("APP1118");
/// The complete command journal span is unavailable.
pub const ACTION_UNCERTIFIED_SPAN: Code = Code::error("APP1119");
/// A nominal query changed accepted state.
pub const ACTION_QUERY_CHANGED_STATE: Code = Code::error("APP1120");
/// The logical command revision is exhausted.
pub const ACTION_REVISION_EXHAUSTED: Code = Code::error("APP1121");
/// An action cannot reserve journal and recovery epochs.
pub const ACTION_EPOCH_EXHAUSTED: Code = Code::error("APP1122");
/// The expected logical command revision differs.
pub const ACTION_STATE_STALE: Code = Code::error("APP1123");

/// Command ID is not valid.
pub(crate) const COMMAND_ID: Code = Code::error("APP0001");
/// Command ID registered twice.
pub(crate) const COMMAND_DUPLICATE: Code = Code::error("APP0002");
/// Command ID starts with a reserved word.
pub(crate) const COMMAND_RESERVED: Code = Code::error("APP0003");
/// Command ID is a prefix of another command ID.
pub(crate) const COMMAND_PREFIX: Code = Code::error("APP0004");
/// Knob name is not valid.
pub(crate) const KNOB_NAME: Code = Code::error("APP0005");
/// Knob registered twice.
pub(crate) const KNOB_DUPLICATE: Code = Code::error("APP0006");
/// Knob name is a segment prefix of another knob name.
pub(crate) const KNOB_PREFIX: Code = Code::error("APP0007");
/// A command declares a knob namespace that matches no knob.
pub(crate) const NAMESPACE_UNKNOWN: Code = Code::error("APP0008");
/// A knob default fails its own check.
pub(crate) const KNOB_DEFAULT: Code = Code::error("APP0009");
/// Diagnostic code is not valid.
pub(crate) const CODE_INVALID: Code = Code::error("APP0010");
/// Diagnostic code registered twice.
pub(crate) const CODE_DUPLICATE: Code = Code::error("APP0011");
/// A command declares an input or output that is not a path parameter.
pub(crate) const IO_PARAM: Code = Code::error("APP0012");
/// A command provides and invalidates the same fact.
pub(crate) const FACT_CONFLICT: Code = Code::error("APP0013");
/// A query command provides or invalidates a fact.
pub(crate) const FACT_QUERY: Code = Code::error("APP0014");
/// A fact appears twice in one list of a command.
pub(crate) const FACT_DUPLICATE: Code = Code::error("APP0015");
/// A command parameter has the option name of a global CLI option.
pub(crate) const PARAM_RESERVED: Code = Code::error("APP0016");
/// A string parameter is not classified as a file or as a plain string.
pub(crate) const PARAM_UNCLASSIFIED: Code = Code::error("APP0017");
/// A string inside a nested parameter is not classified as a file or as a plain string.
pub(crate) const NESTED_UNCLASSIFIED: Code = Code::error("APP0018");
/// A parameter has a shape that holds strings and cannot be classified.
pub(crate) const SHAPE_UNSUPPORTED: Code = Code::error("APP0019");
/// A command has no description.
pub(crate) const HELP_NO_DESCRIPTION: Code = Code::error("APP0020");
/// A command has no example.
pub(crate) const HELP_NO_EXAMPLE: Code = Code::error("APP0021");
/// A command parameter has no description.
pub(crate) const HELP_PARAM_UNDOCUMENTED: Code = Code::error("APP0022");
/// A command names a diagnostic code that is not registered.
pub(crate) const HELP_CODE_UNKNOWN: Code = Code::error("APP0023");
/// A command names a related command that is not registered.
pub(crate) const HELP_SEE_ALSO_UNKNOWN: Code = Code::error("APP0024");
/// A knob has no description.
pub(crate) const HELP_KNOB_UNDOCUMENTED: Code = Code::error("APP0025");
/// A command has no summary.
pub(crate) const HELP_NO_SUMMARY: Code = Code::error("APP0026");
/// An example of a command has an empty title or an empty body.
pub(crate) const HELP_EXAMPLE_EMPTY: Code = Code::error("APP0027");
/// A command lists a diagnostic code twice.
pub(crate) const HELP_CODE_DUPLICATE: Code = Code::error("APP0028");
/// A command lists itself as a related command.
pub(crate) const HELP_SEE_ALSO_SELF: Code = Code::error("APP0029");
/// A command lists a related command twice.
pub(crate) const HELP_SEE_ALSO_DUPLICATE: Code = Code::error("APP0030");
/// A command lists a phase twice.
pub(crate) const PHASE_DUPLICATE: Code = Code::error("APP0031");
/// A command lists a summary metric twice.
pub(crate) const SUMMARY_DUPLICATE: Code = Code::error("APP0032");
/// A command lists a summary metric that depends on a value that crosses steps.
pub(crate) const SUMMARY_CROSS_STEP: Code = Code::error("APP0056");
/// A command gives a progress unit to a phase it does not list.
pub(crate) const PROGRESS_UNKNOWN_PHASE: Code = Code::error("APP0033");
/// A command that is not a query is marked servable.
pub(crate) const SERVABLE_MUTATION: Code = Code::error("APP0034");
/// A command that writes files is marked servable.
pub(crate) const SERVABLE_WRITES: Code = Code::error("APP0035");
/// A command declares a parameter `label`, which flow scripts give every call.
pub(crate) const PARAM_LABEL: Code = Code::error("APP0036");
/// A command has the name of a function of the flow script core.
pub(crate) const COMMAND_SCRIPT_RESERVED: Code = Code::error("APP0037");
/// A command declares a parameter named `knobs`, the option of every script call.
pub(crate) const PARAM_KNOBS: Code = Code::error("APP0060");

/// A pass reads a knob outside the namespaces of its command.
pub(crate) const PASS_KNOB: Code = Code::error("APP0038");
/// A pass raises a code its command does not list.
pub(crate) const PASS_CODE: Code = Code::error("APP0039");
/// A pass opens a phase its command does not list.
pub(crate) const PASS_PHASE: Code = Code::error("APP0040");
/// A pass writes a part the contract of its command does not cover.
pub(crate) const PASS_WRITES: Code = Code::error("APP0041");
/// A pass names an option twice.
pub(crate) const PASS_OPTION_TWICE: Code = Code::error("APP0042");
/// A pass option sets a knob that is not known or not declared by the pass.
pub(crate) const PASS_OPTION_KNOB: Code = Code::error("APP0043");
/// A pass option sets a knob that is not semantic.
pub(crate) const PASS_OPTION_CLASS: Code = Code::error("APP0044");
/// A pass option sets a knob that another command replays.
pub(crate) const PASS_OPTION_REPLAYED: Code = Code::error("APP0045");
/// The facts of a command differ from those of its passes.
pub(crate) const PASS_FACTS: Code = Code::error("APP0046");
/// The check of a pass names a knob the pass does not declare.
pub(crate) const PASS_CHECK_KNOB: Code = Code::error("APP0047");

/// A pass requires a fact that an earlier part of its command broke.
pub(crate) const PASS_FACT_ORDER: Code = Code::error("APP0048");
/// A pass without a check gives no reason.
pub(crate) const PASS_EXEMPT: Code = Code::error("APP0049");
/// A pass id is not a lower case name.
pub(crate) const PASS_ID: Code = Code::error("APP0050");
/// A pass is in a pipeline twice.
pub(crate) const PASS_ID_TWICE: Code = Code::error("APP0051");
/// A pass is run before a pass it consumes.
pub(crate) const PASS_AFTER: Code = Code::error("APP0052");
/// The enable knob of a pass is unknown, not boolean, or not declared by the pass.
pub(crate) const PASS_GATE: Code = Code::error("APP0054");
/// The enable knob of a pass has another default than the pass says.
pub(crate) const PASS_GATE_DEFAULT: Code = Code::error("APP0128");
/// A command stamped `sc-app` is not one of the commands `sc-app` may register.
pub(crate) const COMMAND_OWNER: Code = Code::error("APP0055");
/// A pass declares an input kind that is no op kind of its IR.
pub(crate) const PASS_INPUT_KIND: Code = Code::error("APP0057");
/// A default pipeline gives options to an entry that is not in it.
pub(crate) const PASS_DEFAULT_AT: Code = Code::error("APP0058");
/// A default pipeline gives an entry an option its pass does not have.
pub(crate) const PASS_DEFAULT_OPTION: Code = Code::error("APP0059");
/// A pass id is the name of an anchor or of a unit kind.
pub(crate) const PASS_ID_RESERVED: Code = Code::error("APP0053");

/// A flow file cannot be read.
pub(crate) const FLOW_READ: Code = Code::error("APP0101");
/// A step path is not valid.
pub(crate) const STEP_PATH: Code = Code::error("APP0102");
/// A step path is used twice.
pub(crate) const STEP_DUPLICATE: Code = Code::error("APP0103");
/// A step or hook names an unknown command.
pub(crate) const STEP_COMMAND: Code = Code::error("APP0104");
/// A step's `after` names no earlier step.
pub(crate) const STEP_AFTER: Code = Code::error("APP0105");
/// A flow cannot be written as TOML.
pub(crate) const FLOW_WRITE: Code = Code::error("APP0106");
/// `--from` or `--to` names an unknown step.
pub(crate) const SELECT_UNKNOWN: Code = Code::error("APP0107");
/// `--from` and `--to` select no step.
pub(crate) const SELECT_EMPTY: Code = Code::error("APP0108");

/// A pipeline text does not follow the grammar.
pub(crate) const PIPELINE_SYNTAX: Code = Code::error("APP0109");
/// A step has a `pipeline` key and its command runs no pipeline.
pub(crate) const PIPELINE_NONE: Code = Code::error("APP0110");
/// The anchor of a pipeline is not the IR of its command.
pub(crate) const PIPELINE_ANCHOR: Code = Code::error("APP0111");
/// A pipeline names a pass that no command registers.
pub(crate) const PIPELINE_PASS_UNKNOWN: Code = Code::error("APP0112");
/// A pipeline names a pass of another IR than its anchor.
pub(crate) const PIPELINE_PASS_IR: Code = Code::error("APP0113");
/// A nest names a unit kind that the IR of the pipeline does not have.
pub(crate) const PIPELINE_UNIT: Code = Code::error("APP0114");
/// A nest holds a pass that works on the whole subject.
pub(crate) const PIPELINE_NEST: Code = Code::error("APP0115");
/// A pass in a pipeline is given an option it does not have.
pub(crate) const PIPELINE_OPTION: Code = Code::error("APP0116");
/// A pipeline names a pass that its command does not run.
pub(crate) const PIPELINE_NOT_HOSTED: Code = Code::error("APP0117");
/// A pipeline names a pass twice.
pub(crate) const PIPELINE_TWICE: Code = Code::error("APP0118");
/// A pipeline runs a pass before a pass it consumes.
pub(crate) const PIPELINE_AFTER: Code = Code::error("APP0119");
/// A pipeline names a pass whose enable knob is off for the step.
pub(crate) const PIPELINE_GATE_OFF: Code = Code::error("APP0120");
/// A pipeline leaves out a pass whose enable knob is on for the step.
pub(crate) const PIPELINE_GATE_ON: Code = Code::error("APP0121");
/// `--set` gives a knob that a pass option of a step also sets.
pub(crate) const PIPELINE_SET_CONFLICT: Code = Code::error("APP0122");
/// A pass option was not read by its pass.
pub(crate) const PIPELINE_OPTION_UNREAD: Code = Code::error("APP0123");
/// The passes of a pipeline need a fact that an earlier pass broke.
pub(crate) const PIPELINE_FACTS: Code = Code::error("APP0124");
/// A segment of a pipeline is anchored on another IR than the pipeline is on there.
pub(crate) const PIPELINE_SEGMENT: Code = Code::error("APP0125");
/// A pass that hands another IR over is not the last pass of its segment.
pub(crate) const PIPELINE_HANDOVER: Code = Code::error("APP0126");
/// A pass that hands another IR over is left out of a pipeline.
pub(crate) const PIPELINE_HANDOVER_OMITTED: Code = Code::error("APP0127");

/// A knob name is unknown.
pub(crate) const KNOB_UNKNOWN: Code = Code::error("APP0201");
/// One knob is set twice in one table.
pub(crate) const KNOB_TWICE: Code = Code::error("APP0204");
/// A run-scoped knob is set in a step.
pub(crate) const KNOB_RUN_SCOPED: Code = Code::error("APP0205");

/// A step sets a semantic knob outside the namespaces of its commands.
pub(crate) const KNOB_STEP_NAMESPACE: Code = Code::error("APP0206");

/// A declared input file does not exist.
pub(crate) const INPUT_MISSING: Code = Code::error("APP0301");
/// The build id is unknown.
pub const BUILD_ID_UNKNOWN: Code = Code::note("APP0302");
/// A step reads a file that a step on another branch writes.
pub(crate) const INPUT_OTHER_BRANCH: Code = Code::error("APP0303");
/// A step hash that is needed was not computed.
pub(crate) const HASH_MISSING: Code = Code::error("APP0304");
/// A step reads a file that it or a later step on its chain also writes.
pub(crate) const INPUT_REWRITTEN: Code = Code::error("APP0305");
/// `db.migrate` without `out` replaces its input file inside a flow of more than one step.
pub(crate) const MIGRATE_IN_PLACE: Code = Code::error("APP0306");
/// The build id is unknown under `--hermetic`.
pub(crate) const BUILD_ID_UNKNOWN_HERMETIC: Code = Code::error("APP0307");

/// A diagnostic code is unknown.
pub const CODE_UNKNOWN: Code = Code::error("APP0401");
/// `--hermetic` rejects an enabled determinism opt-out.
pub(crate) const HERMETIC_OPT_OUT: Code = Code::error("APP0402");
/// `--hermetic` rejects a Python hook.
pub(crate) const HERMETIC_PYTHON: Code = Code::error("APP0403");
/// A Python hook needs the Python front-end.
pub(crate) const PYTHON_FRONT_END: Code = Code::error("APP0404");
/// An interactive command (`siliconcraft watch`, `siliconcraft run` without a flow, `siliconcraft run -i`) needs a terminal.
pub const NO_TERMINAL: Code = Code::error("APP0405");
/// A line typed in `siliconcraft run` cannot be run.
pub const SHELL_LINE: Code = Code::error("APP0406");
/// `undo` in `siliconcraft run` with no line to take back.
pub const SHELL_NOTHING_TO_UNDO: Code = Code::error("APP0407");
/// `redo` in `siliconcraft run` with no line that `undo` took back.
pub const SHELL_NOTHING_TO_REDO: Code = Code::error("APP0408");
/// `save` in `siliconcraft run` would overwrite a file.
pub const SHELL_SAVE_EXISTS: Code = Code::error("APP0409");
/// `unset` in `siliconcraft run` names a knob that is not set there.
pub const SHELL_KNOB_NOT_SET: Code = Code::error("APP0410");
/// `save` in `siliconcraft run` with no line that ran.
pub const SHELL_NOTHING_TO_SAVE: Code = Code::error("APP0411");
// `APP0412` (the interactive session held the most lines it kept) and `APP0413` (an option
// of `siliconcraft` did not apply to the interactive session) are retired and never reused: the
// session writes a run directory, so it keeps every line and takes every option.
/// `siliconcraft help` or `help` in `siliconcraft run` names no command, knob or built-in.
pub const HELP_TOPIC_UNKNOWN: Code = Code::error("APP0414");
/// The trace filter (`--trace` or `SC_LOG`) is not valid.
pub const BAD_TRACE_FILTER: Code = Code::error("APP0415");
/// A trace filter was given, but a `tracing` subscriber is installed already.
pub const TRACE_ALREADY_SET: Code = Code::error("APP0416");
/// `--trace` was given to a run that writes no run directory.
pub const TRACE_NO_RUN_DIR: Code = Code::error("APP0417");
/// The terminal of an interactive `siliconcraft run` does not support scroll regions.
pub const NO_SCROLL_REGIONS: Code = Code::error("APP0418");
/// `siliconcraft run FLOW` was given a flow file with no step.
pub const FLOW_EMPTY: Code = Code::error("APP0419");
/// `save` in an interactive `siliconcraft run` under `--hermetic`: the mode is not in the file.
pub const SAVE_HERMETIC: Code = Code::note("APP0420");
/// The session of `siliconcraft run` panicked outside a command.
pub const SESSION_PANICKED: Code = Code::error("APP0421");
/// `phases.json` of a run could not be written.
pub const PHASES_NOT_WRITTEN: Code = Code::warning("APP0422");
/// The stream of the session does not see its steps, so loop rows are missing.
pub const STREAM_UNSEEN: Code = Code::warning("APP0423");
/// `stream.jsonl` reached its size cap.
pub const STREAM_CAPPED: Code = Code::warning("APP0424");
/// The run directory of `siliconcraft serve` cannot be trusted.
pub const SERVE_RUN_DIR: Code = Code::error("APP1401");
/// Another server already holds the run directory.
pub const SERVE_BUSY: Code = Code::error("APP1402");
/// A session file of a run directory cannot be trusted.
pub const SERVE_SESSION_FILE: Code = Code::error("APP1403");
/// The server cannot publish its socket or its record.
pub const SERVE_IO: Code = Code::error("APP1404");
/// The tile pyramid of the served checkpoint cannot be built or stored.
pub const SERVE_PYRAMID: Code = Code::error("APP1405");
/// A pyramid sidecar of the run directory is left out and built again.
pub const SERVE_PYRAMID_REBUILT: Code = Code::note("APP1406");
/// The server stopped on an I/O error while serving.
pub const SERVE_STOPPED: Code = Code::error("APP1407");
/// A connection could not be accepted this time; the server goes on.
pub const SERVE_ACCEPT_RETRY: Code = Code::note("APP1408");
/// A live rebuild of the tile pyramid failed; the old view stays.
pub const SERVE_REBUILD: Code = Code::error("APP1409");
/// The server cannot start a thread, catch signals or serve with the options it was given.
pub const SERVE_START: Code = Code::error("APP1410");
/// The served checkpoint cannot be timed: no constraints, or constraints with no clock.
pub const SERVED_TIMING_NO_CLOCK: Code = Code::error("APP1411");
/// The served design has no global route, so there is no route map.
pub const SERVED_ROUTE_NONE: Code = Code::error("APP1465");
/// The capacity made again for the route map is not on the grid of the stored route.
pub const SERVED_ROUTE_STALE: Code = Code::error("APP1466");
/// A request panicked while it held the timer of the served view.
pub const SERVED_TIMER_LOST: Code = Code::error("APP1414");
/// A `--set` knob of `siliconcraft serve` that no servable command and not the timer reads.
pub const SERVE_KNOB_UNREAD: Code = Code::note("APP1420");
/// A served request of a command asks for a file to be written.
pub const SERVED_NO_FILE: Code = Code::error("APP1421");
/// A query asks for the markers of a rule check that the served view has not run.
pub const SERVED_DRC_NOT_RUN: Code = Code::error("APP1422");
/// A timing command names a scenario the design does not have.
pub const UNKNOWN_SCENARIO: Code = Code::error("APP1425");
/// A design with blocks read as units has more than one scenario.
pub const UNIT_ONE_SCENARIO: Code = Code::error("APP1471");
/// A step times one corner of a design that has more.
pub const STEP_ONE_CORNER: Code = Code::note("APP1427");
/// The rules file and the library have different numbers of routing layers.
pub const EXTRACT_LAYER_COUNT: Code = Code::error("APP1434");
/// `route.extract` has no extraction rules: no `rules` file and none in the library.
pub const EXTRACT_NO_RULES: Code = Code::error("APP1481");
/// `timing.wire = table` and the loaded library has no extraction tables.
pub const WIRE_TABLE_NO_RULES: Code = Code::error("APP1482");
/// `timing.wire = table` on a design with no stored global route and no grid inputs.
pub const WIRE_TABLE_NO_GRID: Code = Code::error("APP1483");
/// A layer of the wire table has no metal number or no wire data.
pub const WIRE_TABLE_NO_METAL: Code = Code::error("APP1484");
/// A layer of the wire table has no resistance per um.
pub const WIRE_TABLE_NO_WIRE_R: Code = Code::error("APP1485");
/// A cut layer between two layers of the wire table has no resistance.
pub const WIRE_TABLE_NO_CUT_R: Code = Code::error("APP1486");
/// The library set of the wire table has no database unit per micron.
pub const WIRE_TABLE_NO_DBU: Code = Code::error("APP1487");
/// The wire table of `timing.wire = table` cannot be built.
pub const WIRE_TABLE_BUILD: Code = Code::error("APP1488");
/// `route.extract` has a parameter of the source that it does not use.
pub const EXTRACT_OTHER_SOURCE: Code = Code::error("APP1489");
/// `route.extract` has a model file and no temperature.
pub const EXTRACT_NO_TEMPERATURE: Code = Code::error("APP1490");
/// An entry of `layer_map` of `route.extract` cannot be used.
pub const EXTRACT_LAYER_MAP: Code = Code::error("APP1491");
/// `route.extract` has a model file and no corner.
pub const EXTRACT_NO_CORNER: Code = Code::error("APP1492");
/// A parameter gives wire data and the library has a model of its wires.
pub const EXTRACT_MODEL_IN_LIBRARY: Code = Code::error("APP1493");
/// The corners of one RC corner have libraries with different models of the wires.
pub const EXTRACT_TWO_MODELS: Code = Code::error("APP1494");
/// `power.report` names a scenario the design does not have.
pub const UNKNOWN_POWER_SCENARIO: Code = Code::error("APP1441");
/// `power.report` cannot write the file of `nets_out`.
pub const POWER_NETS_OUT: Code = Code::error("APP1440");

// `APP1301` (a flow script has an extension whose front end the build does not have) is retired
// and never reused: every build has the Tcl front end.
/// A run option of TOML flows is given with a flow script.
pub const SCRIPT_FLOW_OPTION: Code = Code::error("APP1302");
/// A script call names no command of the call table.
pub const SCRIPT_UNKNOWN_COMMAND: Code = Code::error("APP1303");
/// A script call passes a parameter the command does not have.
pub const SCRIPT_UNKNOWN_PARAM: Code = Code::error("APP1304");
/// A script call passes a value of the wrong type.
pub const SCRIPT_PARAM_TYPE: Code = Code::error("APP1305");
/// A script call leaves out a required parameter.
pub const SCRIPT_PARAM_MISSING: Code = Code::error("APP1306");
/// A script call passes one parameter twice.
pub const SCRIPT_PARAM_TWICE: Code = Code::error("APP1307");
/// A label or a procedure name of a script call is not one step path segment.
pub const SCRIPT_NAME: Code = Code::error("APP1308");
/// A script made more calls than its call limit.
pub const SCRIPT_CALL_LIMIT: Code = Code::error("APP1309");
/// A script reads a knob that is not registered.
pub const SCRIPT_KNOB_UNKNOWN: Code = Code::error("APP1310");
/// A script sources a file outside the script folder and the library folders.
pub const SCRIPT_SOURCE_OUTSIDE: Code = Code::error("APP1311");
/// A script or a sourced file is not UTF-8 text.
pub const SCRIPT_NOT_TEXT: Code = Code::error("APP1312");
/// An integer of a command output does not fit a script integer.
pub const SCRIPT_VALUE_RANGE: Code = Code::error("APP1313");
/// The design could not be restored after a failed script call.
pub const SCRIPT_RESTORE: Code = Code::error("APP1314");
/// A checkpoint name of a script is not a valid name.
pub const SCRIPT_CHECKPOINT_NAME: Code = Code::error("APP1315");
/// A line a script printed.
pub const SCRIPT_PRINT: Code = Code::note("APP1316");
/// A script call after the run was cancelled.
pub const SCRIPT_CANCELLED: Code = Code::error("APP1317");
/// A Tcl flow script uses a Tcl command that flow scripts do not support.
pub const SCRIPT_TCL_UNSUPPORTED: Code = Code::error("APP1318");
/// A Tcl flow script nests commands deeper than the recursion limit.
pub const SCRIPT_TCL_DEPTH: Code = Code::error("APP1319");
/// A Tcl flow script ended with a Tcl error that is not the error of a call.
pub const SCRIPT_TCL_ERROR: Code = Code::error("APP1320");
/// A script call passes an integer outside the range of a script integer.
pub const SCRIPT_ARG_RANGE: Code = Code::error("APP1321");
/// A word of a command call in a Tcl flow script is not an option.
pub const SCRIPT_TCL_WORD: Code = Code::error("APP1322");
/// A Tcl flow script nests substitutions or expression operators too deep for the interpreter.
pub const SCRIPT_TCL_NESTING: Code = Code::error("APP1323");
/// A Tcl command of a flow script would make a string, list or integer that is too large.
pub const SCRIPT_TCL_SIZE: Code = Code::error("APP1324");
/// A Tcl flow script names a procedure like a command flow scripts provide.
pub const SCRIPT_TCL_RESERVED: Code = Code::error("APP1325");
/// A script sets a knob that is not registered.
pub const SCRIPT_KNOB_SET_UNKNOWN: Code = Code::error("APP1326");
/// A script sets a knob that applies to the whole run.
pub const SCRIPT_KNOB_RUN_LEVEL: Code = Code::error("APP1327");
/// The knobs of a Tcl script call are not pairs of names and values.
pub const SCRIPT_TCL_KNOBS: Code = Code::error("APP1328");
/// A Tcl flow script calls `glob` on a folder outside the script folder and the library folders.
pub const SCRIPT_GLOB_OUTSIDE: Code = Code::error("APP1329");
/// A Tcl flow script calls `glob` with an option that flow scripts do not support.
pub const SCRIPT_GLOB_OPTION: Code = Code::error("APP1330");
/// A `glob` of a Tcl flow script matches more paths than its bound.
pub const SCRIPT_GLOB_LIMIT: Code = Code::error("APP1331");
/// A `glob` of a Tcl flow script matches nothing.
pub const SCRIPT_GLOB_NONE: Code = Code::error("APP1332");
/// `--library-folder` is given without a flow script.
pub const SCRIPT_FOLDER_NO_SCRIPT: Code = Code::error("APP1333");
/// A flow script run was cancelled in a step that kept its result; its design is saved.
pub const SCRIPT_CANCEL_SAVED: Code = Code::note("APP1334");

/// The run directory is in use.
pub(crate) const RUN_DIR_IN_USE: Code = Code::error("APP0501");
/// An input run was given but the run does not read it.
pub(crate) const INPUT_RUN_UNUSED: Code = Code::note("APP0502");
/// The run does not write `metrics.parquet` because the `parquet` feature is off.
pub(crate) const PARQUET_OFF: Code = Code::note("APP0503");
/// An owned checkpoint would be written outside the run directory.
pub(crate) const CHECKPOINT_OUTSIDE_RUN: Code = Code::error("APP0504");

/// The run directory or its `checkpoints` folder cannot be resolved before a save.
pub(crate) const CHECKPOINT_UNRESOLVED: Code = Code::error("APP0505");
/// The folder of an output file of a step cannot be created.
pub(crate) const OUTPUT_FOLDER: Code = Code::error("APP0506");

/// A step input has no stored checkpoint.
pub(crate) const STORE_MISSING: Code = Code::error("APP0601");
/// The stored checkpoint has another hash than the step expects.
pub(crate) const STORE_HASH: Code = Code::error("APP0602");
/// The stored checkpoint was written by another build.
pub(crate) const STORE_BUILD: Code = Code::note("APP0603");
/// The alias file of a query step is damaged.
pub(crate) const STORE_ALIAS: Code = Code::error("APP0604");
/// The stored checkpoint was written by another build, under `--hermetic`.
pub(crate) const STORE_BUILD_HERMETIC: Code = Code::error("APP0605");

/// A step requires a fact that does not hold.
pub(crate) const FACT_MISSING: Code = Code::error("APP0701");
/// A disabled step would provide a fact that a later step requires.
pub(crate) const FACT_DISABLED: Code = Code::error("APP0702");
/// The facts recorded for a step differ from its contract.
pub(crate) const FACT_RECORDED: Code = Code::error("APP0703");
/// The facts of a resume input differ from the facts derived from the flow.
pub(crate) const FACT_RESUME: Code = Code::error("APP0704");
/// The contracts hold no facts for a step the runner needs.
pub(crate) const CONTRACT_MISSING: Code = Code::error("APP0705");
/// A start input was given for a first step that has no input step.
pub(crate) const START_ROOT: Code = Code::error("APP0706");

/// `place.split_ties` left a tie net as it is.
pub(crate) const TIE_SPLIT_SKIPPED: Code = Code::note("APP0907");

/// A knob of the equivalence commands has the value of its default.
pub(crate) const EQUIV_KNOB_DEFAULT: Code = Code::note("APP1003");
/// A file of an equivalence command cannot be written.
pub(crate) const EQUIV_FILE: Code = Code::error("APP1004");

/// The design holds no frozen Word IR for an equivalence command.
pub(crate) const EQUIV_NO_GOLDEN: Code = Code::error("APP1005");
/// The design holds no record of the request that made the frozen Word IR.
pub(crate) const EQUIV_NO_BUNDLE: Code = Code::error("APP1006");
/// `equiv.netlist` is given no Liberty file.
pub(crate) const EQUIV_NO_LIBERTY: Code = Code::error("APP1007");
/// The design holds no record of the elaboration request for `equiv.netlist`.
pub(crate) const EQUIV_NETLIST_NO_BUNDLE: Code = Code::error("APP1008");
// `APP1009` (`equiv.sweep_log` has more than one folder) is retired and never reused: that knob is gone.
/// An equivalence command takes its clocks from the constraints.
pub(crate) const EQUIV_CLOCKS_FROM: Code = Code::note("APP1010");
/// The source of a clock in the constraints is no list of port names.
pub(crate) const EQUIV_CLOCK_SOURCE: Code = Code::error("APP1011");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: ACTION_NOTHING_TO_UNDO,
        summary: "No accepted command can be undone.",
        explanation: "The active accepted branch has no mutation to undo. Severity: error.",
    },
    CodeInfo {
        code: ACTION_NOTHING_TO_REDO,
        summary: "No accepted command can be redone.",
        explanation: "The accepted branch has no retained redo target. Severity: error.",
    },
    CodeInfo {
        code: ACTION_NON_UNDOABLE,
        summary: "The command is not certified undoable.",
        explanation: "A mutation participant does not declare undo support, or the command has a Python hook. Severity: error.",
    },
    CodeInfo {
        code: ACTION_UNCERTIFIED_SPAN,
        summary: "The complete command journal span is unavailable.",
        explanation: "Source or generation changed, the recorded evidence is incomplete, or the targeted journal span or accepted frontier no longer matches. Severity: error.",
    },
    CodeInfo {
        code: ACTION_QUERY_CHANGED_STATE,
        summary: "A nominal query changed accepted state.",
        explanation: "A nominal query changed the database marker or accepted facts and therefore blocks whole-command actions. Severity: error.",
    },
    CodeInfo {
        code: ACTION_REVISION_EXHAUSTED,
        summary: "The logical command revision is exhausted.",
        explanation: "The next accepted logical command revision cannot be represented. The attempt is refused before command or action effects. Severity: error.",
    },
    CodeInfo {
        code: ACTION_EPOCH_EXHAUSTED,
        summary: "An action cannot reserve journal and recovery epochs.",
        explanation: "The database cannot represent every action move plus one checkpoint recovery epoch. The action is refused before its first effect. Severity: error.",
    },
    CodeInfo {
        code: ACTION_STATE_STALE,
        summary: "The expected logical command revision differs.",
        explanation: "The complete expected view matches, but the expected logical command revision differs from the current accepted revision. Severity: error.",
    },
    CodeInfo {
        code: QUERY_CHANGED_READ_ONLY,
        summary: "Command changed a read-only design.",
        explanation: "A command changed source identity, generation, epoch, allocator high-water marks or names across an explicitly read-only execution boundary. The Session rejects the command and attempts checkpoint recovery before admitting more work. Severity: error.",
    },
    CodeInfo {
        code: REPLAY_BUILD_MISMATCH,
        summary: "Interactive build identity differs from the Session.",
        explanation: "The requested build text or known flag differs from the Session constructor build. Use the actual Session build when preparing a persistent command. Severity: error.",
    },
    CodeInfo {
        code: REPLAY_WORKERS_MISMATCH,
        summary: "Interactive worker identity differs from the Session.",
        explanation: "The requested worker versions or digests differ from the actual Session worker pins. Supply matching verified worker configuration before executing or reconstructing replay. Severity: error.",
    },
    CodeInfo {
        code: SESSION_STORE_LIFETIME,
        summary: "Persistent Session store cannot be replaced.",
        explanation: "Enabled persistent history or retained recovery ownership fixes the store for this Session lifetime. A replacement would discard owned files or transfer identities to a foreign store. Start a new Session to select another store. Severity: error.",
    },
    CodeInfo {
        code: RECOVERY_SEQUENCE,
        summary: "Recovery identity counter exhausted.",
        explanation: "A new checked Session recovery baseline identity cannot be represented. Start a new Session. Severity: error.",
    },
    CodeInfo {
        code: HISTORY_RESERVATION,
        summary: "History metadata reservation failed.",
        explanation: "The allocator could not reserve the explicit accepted record metadata capacity. No interactive execution starts. Severity: error.",
    },
    CodeInfo {
        code: HISTORY_RECORD_ENCODE,
        summary: "Replay record cannot be encoded.",
        explanation: "The assembled step and its execution settings cannot be written as a canonical replay record. No interactive execution starts. Severity: error.",
    },
    CodeInfo {
        code: HISTORY_POLICY_CHANGED,
        summary: "Retained history policy cannot change.",
        explanation: "A Session with enabled history keeps its original explicit policy and accepted record lifetime. Start a new Session to choose another policy. Severity: error.",
    },
    CodeInfo {
        code: RECOVERY_UNSUPPORTED,
        summary: "Store cannot retain recovery baselines.",
        explanation: "Interactive execution requires a store with explicit recovery baseline ownership. Select a supporting store before enabling execution. Severity: error.",
    },
    CodeInfo {
        code: RECOVERY_OWNERSHIP,
        summary: "Recovery identity is not owned.",
        explanation: "A recovery operation names a path or hash that this store does not own for that purpose, or collides with another file. Existing file contents never authorize ownership. Severity: error.",
    },
    CodeInfo {
        code: HISTORY_POLICY,
        summary: "Interactive history policy is invalid.",
        explanation: "The accepted command count must be positive and representable. Choose an explicit bound that fits the host. Severity: error.",
    },
    CodeInfo {
        code: INTERACTIVE_UNAVAILABLE,
        summary: "Interactive execution is unavailable.",
        explanation: "The Session has no eligible trusted accepted input or has not enabled persistent history. Start a new Session or load a valid input. Severity: error.",
    },
    CodeInfo {
        code: INTERACTIVE_STEP,
        summary: "Interactive step boundary is invalid.",
        explanation: "An interactive step must have no historical input or selected range and must use a command path outside the reserved session_recovery namespace. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_RECOVERY,
        summary: "Command recovery failed.",
        explanation: "The accepted command checkpoint could not restore the database. Further interactive execution is unavailable until an explicit valid input reset. Severity: error.",
    },
    CodeInfo {
        code: HISTORY_POLICY_NOTE,
        summary: "Interactive history bounds selected.",
        explanation: "The message records the explicit maximum of accepted commands selected for this Session. Severity: note.",
    },
    CodeInfo {
        code: RUN_DIR_IN_USE,
        summary: "run directory is in use",
        explanation: "The run directory is not empty, or another run claimed it first. A run writes only into a new or empty directory. Use another directory or remove the old one. A directory or file that cannot be created or written is `IO0002`. Severity: error.",
    },
    CodeInfo {
        code: INPUT_RUN_UNUSED,
        summary: "the input run is not used",
        explanation: "An input run was given, but the run does not read it: no `--from` was given, or the first selected step is the root of the flow and works on an empty design. The input run is ignored and is not changed. Remove the input run or select a later first step. Severity: note.",
    },
    CodeInfo {
        code: PARQUET_OFF,
        summary: "metrics.parquet is not written",
        explanation: "This build was made without the `parquet` feature, so the run directory has no `metrics.parquet`. Events, checkpoints and lock files are written as usual. Build with the default features to get the file. Severity: note.",
    },
    CodeInfo {
        code: CHECKPOINT_OUTSIDE_RUN,
        summary: "checkpoint path is outside the run directory",
        explanation: "The run would write a checkpoint where the `checkpoints` folder is not the `checkpoints` folder of the run directory, for example because it is a symbolic link to another folder. A run writes its own checkpoints only inside its run directory, so the file is not written. Remove the link or use another run directory. Severity: error.",
    },
    CodeInfo {
        code: CHECKPOINT_UNRESOLVED,
        summary: "checkpoint folder cannot be resolved",
        explanation: "Before a checkpoint is written, the run resolves the real paths of the run directory and of its `checkpoints` folder. One of them could not be resolved, for example because it was removed during the run. The checkpoint is not written. Use a run directory that stays in place. Severity: error.",
    },
    CodeInfo {
        code: OUTPUT_FOLDER,
        summary: "the folder of an output file cannot be created",
        explanation: "Before a command runs, the step creates the folder of every output file its parameters name, with the folders above it. The operating system refused to create one, for example because a file has the name of a folder on the path or the folder is not writable. The message names the output file and the cause. The command does not run. Severity: error.",
    },
    CodeInfo {
        code: STORE_MISSING,
        summary: "no stored checkpoint for a step input",
        explanation: "A step needs the checkpoint of its input, but the run has none: no input run was given, or the input run has no file for that step. Resume with `--from` and `--input-run`, the directory of a finished run of the same flow. The message names the step and the file. Severity: error.",
    },
    CodeInfo {
        code: STORE_HASH,
        summary: "the stored checkpoint has another hash",
        explanation: "The checkpoint found for a step was written for other inputs: a knob, a param, an input file or the step path changed since. Resuming from it would give other results. Run the earlier steps again, or undo the change. The message shows both hashes. Severity: error.",
    },
    CodeInfo {
        code: STORE_BUILD,
        summary: "the stored checkpoint was written by another build",
        explanation: "The stored checkpoint, copied from a run directory, was written by a build with another tool version than the running one. Results may differ between builds. The run goes on. With `--hermetic` the error `APP0605` is raised instead. Severity: note.",
    },
    CodeInfo {
        code: STORE_BUILD_HERMETIC,
        summary: "the stored checkpoint was written by another build, under --hermetic",
        explanation: "The stored checkpoint, copied from a run directory, was written by a build with another tool version than the running one, and the run is hermetic. A hermetic run does not mix builds, so it refuses the resume before it creates a run directory. Run the earlier steps again with this build. Without `--hermetic` the note `APP0603` is raised instead. Severity: error.",
    },
    CodeInfo {
        code: STORE_ALIAS,
        summary: "the alias file of a query step is damaged",
        explanation: "A query step does not change the design, so its entry in `checkpoints/` is a small `<step>.alias` file that names the earlier step holding the design and the hash of both. The file is missing a line, has a bad hash or step name, or is larger than an alias can be. Run the flow again from the step that wrote it. The message names the step. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_ID,
        summary: "command ID is not valid",
        explanation: "A command was registered with an ID that is not two or more dot-separated segments of lower-case letters, digits and underscores, each starting with a letter. Rename the command. The command is not registered. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_DUPLICATE,
        summary: "command ID registered twice",
        explanation: "Two commands were registered with the same ID. The first one is kept. Give each command its own ID. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_RESERVED,
        summary: "command ID starts with a reserved word",
        explanation: "A command ID starts with `flow`, `explain`, `help` or `run`. These words name built-in commands of the CLI or are kept for them. Rename the command. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_PREFIX,
        summary: "command ID is a prefix of another command ID",
        explanation: "A command ID equals the leading segments of another command ID, such as `a.b` and `a.b.c`. The CLI could not tell a command from a group. Rename one of them. Severity: error.",
    },
    CodeInfo {
        code: KNOB_NAME,
        summary: "knob name is not valid",
        explanation: "A knob was registered with a name that is not two or more dot-separated segments of lower-case letters, digits and underscores, each starting with a letter. Rename the knob. The knob is not registered. Severity: error.",
    },
    CodeInfo {
        code: KNOB_DUPLICATE,
        summary: "knob registered twice",
        explanation: "Two knobs were registered with the same name. The first one is kept. Give each knob its own name. Severity: error.",
    },
    CodeInfo {
        code: KNOB_PREFIX,
        summary: "knob name is a segment prefix of another knob name",
        explanation: "A knob name equals the leading segments of another knob name, such as `a.b` and `a.b.c`. A flow file could not write both. Rename one of them. Severity: error.",
    },
    CodeInfo {
        code: NAMESPACE_UNKNOWN,
        summary: "a command declares a knob namespace that matches no knob",
        explanation: "A command lists a knob namespace in its `knobs` that is no knob name and no leading part of one. This is usually a typo. Fix the namespace or register the knobs. Severity: error.",
    },
    CodeInfo {
        code: KNOB_DEFAULT,
        summary: "a knob default fails its own check",
        explanation: "The default value of a knob does not fit the type or range of the knob. This is a bug in the knob definition. Fix the default or the range. Severity: error.",
    },
    CodeInfo {
        code: CODE_INVALID,
        summary: "diagnostic code is not valid",
        explanation: "A code table lists a code that is not two to four capital letters followed by four digits. Rename the code. Severity: error.",
    },
    CodeInfo {
        code: CODE_DUPLICATE,
        summary: "diagnostic code registered twice",
        explanation: "Two code tables list the same diagnostic code. One code has one meaning. Give each meaning its own code. Severity: error.",
    },
    CodeInfo {
        code: IO_PARAM,
        summary: "a command declares an input or output that is not a path parameter",
        explanation: "A command lists a name in its `inputs` or `outputs` that is no parameter, or whose type is not a string, an optional string or a list of strings. The name is a top-level parameter, or a field path into objects (`design.sdc`) and lists of objects (`libs[].path`; the last field has no `[]`). Fix the list or the parameter type. Severity: error.",
    },
    CodeInfo {
        code: FACT_CONFLICT,
        summary: "a command provides and invalidates the same fact",
        explanation: "A command lists a design fact in both `provides` and `invalidates`. A fact holds after the command or it does not. Remove it from one list. Severity: error.",
    },
    CodeInfo {
        code: FACT_QUERY,
        summary: "a query command provides or invalidates a fact",
        explanation: "A command of kind query lists a design fact in `provides` or `invalidates`. A query does not change the design, so it cannot change which facts hold. Make the command a mutation or empty the lists. Severity: error.",
    },
    CodeInfo {
        code: FACT_DUPLICATE,
        summary: "a fact appears twice in one list of a command",
        explanation: "A command lists the same design fact twice in `requires`, `provides` or `invalidates`. Remove the repeat. Severity: error.",
    },
    CodeInfo {
        code: PARAM_RESERVED,
        summary: "command parameter has the name of a global option",
        explanation: "A parameter name, with `_` written as `-`, equals a global option of the CLI: `run-dir`, `hermetic`, `set`, `sarif`, `color`, `help` or `version`. The CLI could not tell them apart. Rename the parameter. Severity: error.",
    },
    CodeInfo {
        code: PARAM_UNCLASSIFIED,
        summary: "string parameter is not an input, an output or a plain string",
        explanation: "A command has a top-level parameter that is a string, an optional string or a list of strings, also behind a `$ref` such as a newtype, and its name is in none of `inputs`, `outputs` and `plain_strings`. If it is the path of a file the command reads or writes, add it to `inputs` or `outputs`, so the step hash covers the file. Otherwise add it to `plain_strings` with `with_plain_strings`. A string inside an object or a list of objects is `APP0018`. Severity: error.",
    },
    CodeInfo {
        code: NESTED_UNCLASSIFIED,
        summary: "nested string parameter is not an input, an output or a plain string",
        explanation: "A command has a parameter that is an object or a list of objects, and a string, an optional string or a list of strings inside it is named in none of `inputs`, `outputs` and `plain_strings`. The name is a field path such as `design.sdc` or `libs[].path`. If it is the path of a file the command reads or writes, add the field path to `inputs` or `outputs`, so the step hash covers the file. Otherwise add it to `plain_strings`. Severity: error.",
    },
    CodeInfo {
        code: SHAPE_UNSUPPORTED,
        summary: "parameter shape the registry cannot classify",
        explanation: "A command has a parameter below which a string can be reached, but that is not a string, a list of strings, or an object or list of objects with such fields. Examples are a map, a tuple, a list of lists, an enum with fields, a type that contains itself, a type nested more than eight levels and a `serde_json::Value`, which can hold a file path. The step hash could not tell which of its strings are files, so the registry refuses it instead of leaving them out. The message names the field and the shape. Change the parameter to a supported shape, or take the strings out of it. Severity: error.",
    },
    CodeInfo {
        code: HELP_NO_DESCRIPTION,
        summary: "command has no description",
        explanation: "A command has an empty `description`, or one that is only white space. The help (`siliconcraft help <command>`) and the reference page are made from it. Set it with `with_description`. Severity: error.",
    },
    CodeInfo {
        code: HELP_NO_EXAMPLE,
        summary: "command has no example",
        explanation: "A command lists no example. Every command carries at least one runnable example; `cargo xtask help-examples` runs it and records its output. Add one with `with_examples`. Severity: error.",
    },
    CodeInfo {
        code: HELP_PARAM_UNDOCUMENTED,
        summary: "command parameter has no description",
        explanation: "A top-level parameter of a command has no description in its params schema. The description is the doc comment of the field in the params type. Add a doc comment to the field. Severity: error.",
    },
    CodeInfo {
        code: HELP_CODE_UNKNOWN,
        summary: "command names an unregistered diagnostic code",
        explanation: "The `diagnostics` list of a command holds a code that is in no registered code table. Fix the code, or add it to its table. Severity: error.",
    },
    CodeInfo {
        code: HELP_SEE_ALSO_UNKNOWN,
        summary: "command names an unregistered related command",
        explanation: "The `see_also` list of a command holds an id that is not a registered command. Fix the id. Severity: error.",
    },
    CodeInfo {
        code: HELP_KNOB_UNDOCUMENTED,
        summary: "knob has no description",
        explanation: "A knob has an empty `doc`. The help (`siliconcraft help knob <name>`) and the knob reference are made from it. Give the knob a doc line. Severity: error.",
    },
    CodeInfo {
        code: HELP_NO_SUMMARY,
        summary: "command has no summary",
        explanation: "A command has an empty `summary`, or one that is only white space. The summary is the one line of `siliconcraft help`, of the command lists and of the page description. Set it in `CommandMeta::new`. Severity: error.",
    },
    CodeInfo {
        code: HELP_EXAMPLE_EMPTY,
        summary: "example has an empty title or body",
        explanation: "An example of a command has a title or a body (the arguments of a command line, or the flow) that is empty or only white space. Give it both. Severity: error.",
    },
    CodeInfo {
        code: HELP_CODE_DUPLICATE,
        summary: "command lists a diagnostic code twice",
        explanation: "The `diagnostics` list of a command holds the same code more than once. List each code once. Severity: error.",
    },
    CodeInfo {
        code: HELP_SEE_ALSO_SELF,
        summary: "command lists itself as a related command",
        explanation: "The `see_also` list of a command holds the id of the command itself. A command is not related to itself; remove the entry. Severity: error.",
    },
    CodeInfo {
        code: HELP_SEE_ALSO_DUPLICATE,
        summary: "command lists a related command twice",
        explanation: "The `see_also` list of a command holds the same id more than once. List each command once. Severity: error.",
    },
    CodeInfo {
        code: PHASE_DUPLICATE,
        summary: "command lists a phase twice",
        explanation: "The `phases` and `optional_phases` lists of a command hold the same name more than once, in one list or in both. A phase name identifies a phase of the step in the terminal view, so list each name once. Severity: error.",
    },
    CodeInfo {
        code: SUMMARY_DUPLICATE,
        summary: "command lists a summary metric twice",
        explanation: "The `summary_metrics` list of a command holds the same metric name more than once. List each name once. Severity: error.",
    },
    CodeInfo {
        code: SUMMARY_CROSS_STEP,
        summary: "summary metric depends on a value that crosses steps",
        explanation: "The `summary_metrics` list of a command names a metric whose name starts with one of the prefixes of `CROSS_STEP_METRIC_PREFIXES`: the work of the analysis manager or of a timer that the step before may have kept. Such a metric differs between a run that goes on from a checkpoint and one that does not, so the result line would too. Show another metric. Severity: error.",
    },
    CodeInfo {
        code: PROGRESS_UNKNOWN_PHASE,
        summary: "progress unit for a phase the command does not list",
        explanation: "The `progress` list of a command gives a unit to a phase that is in neither `phases` nor `optional_phases`, or gives one phase two units. Name a listed phase once. Severity: error.",
    },
    CodeInfo {
        code: SERVABLE_MUTATION,
        summary: "command is servable but is not a query",
        explanation: "A command marked with `with_servable` has the kind `Mutation`. The viewer server runs servable commands on a served view without a session, so only a query can be servable. Mark the command a query, or remove `with_servable`. Severity: error.",
    },
    CodeInfo {
        code: SERVABLE_WRITES,
        summary: "command is servable but writes files",
        explanation: "A command marked servable lists files in `outputs`. The viewer server runs servable commands on a served view and must not write files, so a command that writes is not servable. Remove `with_serving`, or give the data without a file. A command served on a job (`Serving::Job`) is not this case: it refuses its file parameters itself when it is served (`APP1421`). Severity: error.",
    },
    CodeInfo {
        code: FLOW_READ,
        summary: "flow file cannot be read",
        explanation: "The flow file has a TOML syntax error, does not match the flow schema (a missing or unknown field, or a value of the wrong type), or a hook has both or neither of `command` and `python`, or the params of a step or hook hold a TOML date, a time or a non-finite float (nan, inf). Dates and times are only allowed in knobs. Fix the file at the reported place. Severity: error.",
    },
    CodeInfo {
        code: STEP_PATH,
        summary: "step path is not valid",
        explanation: "A step path must be one or more dot-separated segments of lower-case letters, digits and underscores, each starting with a letter. The path names a directory in the run directory, so it cannot hold anything else. Rename the step. Severity: error.",
    },
    CodeInfo {
        code: STEP_DUPLICATE,
        summary: "step path used twice",
        explanation: "Two steps of a flow have the same path. Each step needs its own path. Rename one of them. Severity: error.",
    },
    CodeInfo {
        code: STEP_COMMAND,
        summary: "a step or hook names an unknown command",
        explanation: "The `command` of a step or of a command hook is not registered. Check the spelling, or list the commands with `siliconcraft help`. Severity: error.",
    },
    CodeInfo {
        code: STEP_AFTER,
        summary: "`after` names no earlier step",
        explanation: "The `after` field of a step must name a step that comes earlier in the file. A flow is a tree, and file order is the run order. Fix the name or move the step. Severity: error.",
    },
    CodeInfo {
        code: FLOW_WRITE,
        summary: "flow cannot be written as TOML",
        explanation: "A param of a step or hook holds `null` or an integer TOML cannot hold, or the step inputs are not a tree in file order. TOML has no null: omit the key instead. Severity: error.",
    },
    CodeInfo {
        code: SELECT_UNKNOWN,
        summary: "`--from` or `--to` names an unknown step",
        explanation: "The step given to `--from` or `--to` is not a step of the flow. Check the step paths in the flow file. Severity: error.",
    },
    CodeInfo {
        code: SELECT_EMPTY,
        summary: "`--from` and `--to` select no step",
        explanation: "No step lies on the input chain of `--to` and also at or below `--from`. Pick a `--from` that is on the chain of `--to`. Severity: error.",
    },
    CodeInfo {
        code: PASS_GATE,
        summary: "the enable knob of a pass is not a boolean knob that the pass declares",
        explanation: "`PassMeta::gate` names the knob that switches a pass on, and a pipeline names the pass if and only if the knob is on. The knob must exist, be boolean, be declared among the knobs of the pass and be one that other commands replay. The message names the command, the pass and the knob. Severity: error.",
    },
    CodeInfo {
        code: PASS_GATE_DEFAULT,
        summary: "the default of the enable knob of a pass is not the one the pass declares",
        explanation: "A pass with an enable knob (`PassMeta::gate`) says whether the knob is off by default (`PassMeta::gate_off_by_default`), and the default pipeline of its command names the pass only when the knob is on by default. The knob has the other default, so the text of the default pipeline and the plan that runs would differ. The message names the command, the pass, the knob and both defaults. Severity: error.",
    },
    CodeInfo {
        code: PASS_INPUT_KIND,
        summary: "a pass declares an input kind that is no op kind of its IR",
        explanation: "`PassMeta::input_kinds` lists the op kinds that a pass needs in its subject, and the runner skips the pass when the subject holds none of them. A name that is no op kind of the IR of the pass would never match, so the pass would be skipped or run by accident; only the Word IR has op kinds to name, so a pass on another IR declares none. The message names the command, the pass and the kind. Severity: error.",
    },
    CodeInfo {
        code: PASS_DEFAULT_AT,
        summary: "a default pipeline gives options to an entry that is not in it",
        explanation: "`HostedPipeline::defaults` names an entry of the default pipeline by its position in `passes`, and the position is past the end of the list. The declaration is code, not a user option, so this is a bug of the command crate. The message names the command or stage, the position and the number of passes. Severity: error.",
    },
    CodeInfo {
        code: PASS_DEFAULT_OPTION,
        summary: "a default pipeline gives an entry an option its pass does not have",
        explanation: "`HostedPipeline::defaults` lists an option name that the option table of the pass of that entry does not hold, so the default could not be applied. The declaration is code, not a user option (a user option is `APP0116`), so this is a bug of the command crate. The message names the command or stage, the pass and the option. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_OWNER,
        summary: "a command is registered by sc-app itself",
        explanation: "The registry stamps each command with the crate whose entry registered it. `sc-app` registers only `db.migrate` and the `pass.<ir>` commands itself; every other command belongs to a command crate. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: PASS_ID_RESERVED,
        summary: "a pass id is the name of an anchor or of a unit kind",
        explanation: "A pass is registered under an id that a pipeline text uses for an anchor (`word`, `bit`, `netlist`, `placed`) or for a unit kind (`modules`, `scopes`, `regions`, `cones`, `nets`, `windows`), so the text `bit(scopes)` could not tell a pass from a nest. Rename the pass. The message names the command and the id. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_SYNTAX,
        summary: "a pipeline text does not follow the grammar",
        explanation: "The `pipeline` key of a step holds text that is not `anchor(list)`, with passes `name` or `name{key=value, ...}` and nests `unit(list)`. A value is a boolean, an integer, a float, a string or an array of strings. The message gives the column of the first problem and what was expected. Fix the text; `reference/flow-file` gives the grammar. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_NONE,
        summary: "a pipeline on a command that runs none",
        explanation: "A step has a `pipeline` key, and its command does not run passes that a flow can name. Remove the key, or use a command that lists a default pipeline in `siliconcraft help <command>`. The message names the step and the command. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_ANCHOR,
        summary: "the anchor of a pipeline is not the IR of its command",
        explanation: "The anchor of the pipeline (`word`, `bit`, `netlist` or `placed`) names another IR than the one the command works on. The message names both. Use the anchor the command gives in its default pipeline. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_PASS_UNKNOWN,
        summary: "a pipeline names an unknown pass",
        explanation: "The name in the pipeline is no pass of any command. `siliconcraft help pass` lists the passes. The message names the pass and the column. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_PASS_IR,
        summary: "a pass is of another IR than the anchor",
        explanation: "A pass in the pipeline works on another IR than the anchor of the pipeline names, so it could not run on the subject the pipeline holds. The message names the pass, its IR and the anchor. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_UNIT,
        summary: "a nest names a unit kind the IR does not have",
        explanation: "A nest `unit(...)` names a kind of unit that the IR of the pipeline does not split into (`bit`: `scopes`, `regions`, `cones`; `netlist`: `regions`, `nets`; `placed`: `windows`; `word`: `modules`). The message names the kind and the IR. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_NEST,
        summary: "a pass that works on the whole subject is nested",
        explanation: "A pass inside a nest runs once per unit and so must propose plans per unit. The pass named works on the whole subject. Move it out of the nest. The message names the pass. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_OPTION,
        summary: "a pass is given an option it does not have",
        explanation: "The pass has no option of that name. `siliconcraft help pass <name>` lists its options with the knob each one sets. The message names the pass, the option and the options it has. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_NOT_HOSTED,
        summary: "a pipeline names a pass the command does not run",
        explanation: "The pass exists, but the command of the step does not run it, so it cannot be named in the pipeline of that step. The message names the command and the passes it runs. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_TWICE,
        summary: "a pipeline names a pass twice",
        explanation: "A pass runs at most once in a pipeline unless its meta says it is repeatable (`PassMeta::repeatable`), because its metrics and phases carry its name; the occurrences of a repeatable pass are numbered. The message names the pass. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_AFTER,
        summary: "a pipeline runs a pass before a pass it consumes",
        explanation: "The pass uses the result of another pass of the same pipeline, which `PassMeta::after` lists, and the pipeline runs it first. Put the consumed pass before it. The message names both. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_GATE_OFF,
        summary: "a pipeline names a pass whose enable knob is off",
        explanation: "The pass runs only when its enable knob is on, and the knob is off for the step, so the pipeline would name a pass that does not run. Turn the knob on or leave the pass out. The knob stays the one source that other commands read to replay the pass, so it is never set by the pipeline. The message names the pass and the knob. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_GATE_ON,
        summary: "a pipeline leaves out a pass whose enable knob is on",
        explanation: "The enable knob of the pass is on for the step, and the pipeline does not name the pass, so a command that replays the knob would expect work that was not done. Name the pass or turn the knob off. The message names the pass and the knob. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_SET_CONFLICT,
        summary: "`--set` gives a knob that a pass option sets",
        explanation: "A step names a pass with an option that sets a knob, and `--set` sets the same knob, so neither could win without the reader knowing. Remove one of them. The message names the knob and the step. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_OPTION_UNREAD,
        summary: "a pass option was not read",
        explanation: "A pass in the pipeline was given an option, and the pass finished without reading the knob. An option is never ignored silently. The message names the pass and the knob. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_FACTS,
        summary: "the passes of a pipeline need a fact that an earlier pass broke",
        explanation: "A pass in the pipeline requires a design fact that an earlier pass of the same pipeline invalidates and no pass makes again. The message names the fact. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_SEGMENT,
        summary: "a segment of a pipeline is on the wrong IR",
        explanation: "A pipeline that changes the IR is written with one segment for each IR, such as `word(lower),bit(dce)`. A segment after the first is anchored on another IR than the one the pipeline is on at that point: the IR that the pass before it handed over, or the IR of the segment before it when that ended with no hand-over. The message names the column of the segment and both IRs. Use the anchor of the IR that the pass before it hands over. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_HANDOVER,
        summary: "a pass that changes the IR does not end its segment",
        explanation: "A pass that hands another IR over (`lower`, `techmap`) is followed by a pass in the same segment, which would run on an IR the pipeline has left. End the segment after the pass and start a segment anchored on the IR it hands over. The message names the pass and the IR. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_HANDOVER_OMITTED,
        summary: "a pass that changes the IR is left out of a pipeline",
        explanation: "A pass that hands another IR over (`lower`, `techmap`) makes the IR that the passes after it work on, so a pipeline cannot skip it. Every other pass of a pipeline is skipped when the text leaves it out. The message names the pass and the IR it hands over. Name the pass in its segment. Severity: error.",
    },
    CodeInfo {
        code: KNOB_UNKNOWN,
        summary: "unknown knob",
        explanation: "A flow `[knobs]` table, a step `knobs` table or a `--set` argument names a knob that is not registered. The message names the knob. Check the spelling, or see the knobs reference page. Severity: error.",
    },
    CodeInfo {
        code: KNOB_TWICE,
        summary: "one knob set twice in one table",
        explanation: "A knob table sets the same knob twice, for example as `demo.density` and as a nested `[demo]` table with `density`. Both forms name the same knob. Keep one of them. Severity: error.",
    },
    CodeInfo {
        code: KNOB_RUN_SCOPED,
        summary: "a run-scoped knob is set in a step",
        explanation: "A run-scoped knob such as `run.threads` applies to the whole run, because a run has one thread pool. A step's `knobs` cannot set it. Set it in the flow `[knobs]` or with `--set`. Severity: error.",
    },
    CodeInfo {
        code: KNOB_STEP_NAMESPACE,
        summary: "step knob outside the step's namespaces",
        explanation: "A step's `knobs` table sets a semantic knob whose namespace is declared by neither the command of the step nor its hook commands, so the step could never read it. Remove the knob, or set it in the flow `[knobs]` if another step reads it. The `run.*` and `diag.*` knobs are always allowed. Severity: error.",
    },
    CodeInfo {
        code: INPUT_MISSING,
        summary: "a declared input file does not exist",
        explanation: "A step or hook command declares a parameter as an input file, and the file named by the parameter does not exist. The step hash covers the content of its input files, so it cannot be computed. The message names the step, the parameter and the path. Check the path, or run the step that makes the file earlier in the flow. Severity: error.",
    },
    CodeInfo {
        code: BUILD_ID_UNKNOWN,
        summary: "build id unknown",
        explanation: "The binary was built without `SC_GIT_COMMIT`, so its build id has no git commit and ends in `+unknown`. Results from it cannot be tied to a source version. Only the cargo commands that `cargo xtask` runs set `SC_GIT_COMMIT` and `SC_GIT_DIRTY`; a plain `cargo build` does not. Under `--hermetic` the error `APP0307` is raised instead. Severity: note.",
    },
    CodeInfo {
        code: BUILD_ID_UNKNOWN_HERMETIC,
        summary: "build id unknown under --hermetic",
        explanation: "The run is hermetic and the binary was built without `SC_GIT_COMMIT`, so its build id has no git commit and ends in `+unknown`. A hermetic run needs a build id that ties its results to a source version, so it is refused before it creates a run directory. Build with `cargo xtask`, which sets `SC_GIT_COMMIT`. Without `--hermetic` the note `APP0302` is raised instead. Severity: error.",
    },
    CodeInfo {
        code: INPUT_OTHER_BRANCH,
        summary: "a step reads a file that a step on another branch writes",
        explanation: "A declared input file of a step is also declared as an output by an enabled step, earlier or later in the file, that is neither on the input chain of the step nor built on it. The two steps are on different branches of the flow, so the file may hold either result and the hash of the reader would not cover it. Give each branch its own output path, or move the reader onto the branch that writes the file. The message names both steps. Severity: error.",
    },
    CodeInfo {
        code: HASH_MISSING,
        summary: "a step hash that is needed was not computed",
        explanation: "A step hash or a producer hash is needed to build the input digests or `config.lock`, but the hashes passed in do not hold it. This is a bug in the caller: compute the hashes with every selected step as needed. Severity: error.",
    },
    CodeInfo {
        code: INPUT_REWRITTEN,
        summary: "a step reads a file that it or a later step on its chain also writes",
        explanation: "A declared input file of a step, made by an earlier step or not, is declared as an output again by the same step (a later hook or the command itself) or by a later step on its input chain. The hash of the reader covers the file as it was when the reader ran, and the next run would find the new content and get another hash. Write to another path. The message names both steps. Severity: error.",
    },
    CodeInfo {
        code: MIGRATE_IN_PLACE,
        summary: "db.migrate replaces its input file inside a flow",
        explanation: "A `db.migrate` step or hook has no `out` param, so it replaces its input checkpoint. The hash of every step that reads that file covers its content before the run, so a replaced file would make a later resume refuse, and the flow could not tell that the step made the file. In-place migration is allowed only as the single command of a run, for example `siliconcraft db migrate --path <file>`. In a flow, set `out` to a new path. Severity: error.",
    },
    CodeInfo {
        code: CODE_UNKNOWN,
        summary: "diagnostic code is unknown",
        explanation: "A key of `diag.policy`, or the code given to `siliconcraft explain`, is not a registered diagnostic code. This is usually a typo. The codes reference page lists every code. Severity: error.",
    },
    CodeInfo {
        code: HERMETIC_OPT_OUT,
        summary: "--hermetic rejects an enabled determinism opt-out",
        explanation: "A knob of the class `opt_out` is set to true, in the flow, in a step or with `--set`, and the run is hermetic. An opt-out trades determinism for speed, so a hermetic run does not allow it. Set the knob to false or run without `--hermetic`. The message names the knob. Severity: error.",
    },
    CodeInfo {
        code: HERMETIC_PYTHON,
        summary: "--hermetic rejects a Python hook",
        explanation: "A selected step has a hook that runs Python code, and the run is hermetic. Python code can read anything, so the step hash does not cover it. Replace the hook with a command hook or run without `--hermetic`. The message names the step. Severity: error.",
    },
    CodeInfo {
        code: PYTHON_FRONT_END,
        summary: "a Python hook needs the Python front-end",
        explanation: "A selected step has a hook that runs Python code, and this front-end cannot run Python. Run the flow from the Python front-end or replace the hook with a command hook. The message names the step. Severity: error.",
    },
    CodeInfo {
        code: NO_TERMINAL,
        summary: "an interactive command needs a terminal",
        explanation: "`siliconcraft watch`, `siliconcraft run` without a flow and `siliconcraft run -i` draw on the terminal and read keys, so standard input and standard output must both be a terminal. The command was started with one of them redirected, for example in a pipe or a CI job. Run it in an interactive terminal. Instead of `siliconcraft watch`, read `events.jsonl` of the run directory; instead of an interactive `siliconcraft run`, run the commands with `siliconcraft <command>` or a flow file with `siliconcraft run FLOW`, which prints plain lines without a terminal. Severity: error.",
    },
    CodeInfo {
        code: SHELL_LINE,
        summary: "a line of siliconcraft run cannot be run",
        explanation: "The line typed in an interactive `siliconcraft run` is not a built-in or a registry command with valid options: a name is unknown (a command, or the topic of `help`), a quote is not closed, an option is unknown, missing or has a value of the wrong type, or the line uses an option of `siliconcraft` that belongs to the whole run (`--set`, `--hermetic`, `--run-dir`, `--sarif`, `--trace`); give those to `siliconcraft run` itself, or use `set NAME=VALUE` for a knob. The message says which, and `help <command>` shows the options. The session is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SHELL_NOTHING_TO_UNDO,
        summary: "siliconcraft run has no line to undo",
        explanation: "`undo` in an interactive `siliconcraft run` takes back the last step of the session, and no step is left. Lines that failed are not kept in the flow of the session, so they cannot be undone. Severity: error.",
    },
    CodeInfo {
        code: SHELL_NOTHING_TO_REDO,
        summary: "siliconcraft run has no line to redo",
        explanation: "`redo` in an interactive `siliconcraft run` puts back the step that `undo` took back last. Nothing was undone, or a new line ran after the `undo` and cleared what could be redone. Severity: error.",
    },
    CodeInfo {
        code: SHELL_SAVE_EXISTS,
        summary: "siliconcraft run save would overwrite a file",
        explanation: "`save <file>` in an interactive `siliconcraft run` writes the steps of the session as a flow file and does not replace a file that exists. Give another name or remove the file. Severity: error.",
    },
    CodeInfo {
        code: SHELL_KNOB_NOT_SET,
        summary: "siliconcraft run unset names a knob that is not set",
        explanation: "`unset <name>` in an interactive `siliconcraft run` drops a knob that `set` gave in this session. The knob was not set, or was unset before. `knobs` marks the knobs that are set. Severity: error.",
    },
    CodeInfo {
        code: SHELL_NOTHING_TO_SAVE,
        summary: "siliconcraft run save has no line to write",
        explanation: "`save <file>` in an interactive `siliconcraft run` writes the steps of the session as a flow file, and the session has no step (none has run, or all were undone). A flow file with no step is not written. Severity: error.",
    },
    CodeInfo {
        code: HELP_TOPIC_UNKNOWN,
        summary: "unknown help topic",
        explanation: "`siliconcraft help` or `help` in an interactive `siliconcraft run` was given words that name no command, no group of commands, no built-in and no knob. A command is written `place.legalize` or `place legalize`, and a knob as `knob run.seed`; a knob has no topic of its own without the word `knob`. `siliconcraft help` lists the commands and `siliconcraft help knob` the knobs. Severity: error.",
    },
    CodeInfo {
        code: BAD_TRACE_FILTER,
        summary: "trace filter is not valid",
        explanation: "The filter of `--trace`, or the value of `SC_LOG` when `--trace` is not given, is not a valid filter expression. A filter is a list of directives separated by commas, such as `sc_synth=debug,info`; a directive is a level (`error`, `warn`, `info`, `debug`, `trace`, `off`) or a target and a level. Severity: error.",
    },
    CodeInfo {
        code: TRACE_ALREADY_SET,
        summary: "trace output cannot start, a subscriber exists",
        explanation: "A trace filter was given (`--trace`, or `SC_LOG`) and `trace.log` should be written, but this process has a `tracing` subscriber already, so a second one cannot be installed. Start the run without the other subscriber, or without a trace filter. Severity: error.",
    },
    CodeInfo {
        code: TRACE_NO_RUN_DIR,
        summary: "--trace without a run directory",
        explanation: "`--trace FILTER` was given, and the trace is written to `trace.log` of the run directory, but this run writes none: `siliconcraft <command>` writes a run directory only with `--run-dir`. Give `--run-dir`, or leave out `--trace`. `SC_LOG` alone is read only by a run that has a run directory, so it never raises this. Severity: error.",
    },
    CodeInfo {
        code: NO_SCROLL_REGIONS,
        summary: "the terminal does not support scroll regions",
        explanation: "An interactive `siliconcraft run` keeps its input and live area at the bottom of the screen and writes finished lines into the scrollback above it with a scroll region, and the terminal did not honour one (the check sets a region and asks for the cursor position). Use a terminal or multiplexer that supports scroll regions, or run a flow file with `siliconcraft run FLOW`, which prints plain lines on such a terminal. Severity: error.",
    },
    CodeInfo {
        code: FLOW_EMPTY,
        summary: "the flow file has no step",
        explanation: "`siliconcraft run FLOW` runs the steps of a flow file, and the file has no `[[step]]` table, so there is nothing to run. Nothing is written, not even a run directory. Add a step, or run `siliconcraft run` without a flow for an interactive session. Severity: error.",
    },
    CodeInfo {
        code: SAVE_HERMETIC,
        summary: "save under --hermetic does not record the mode",
        explanation: "`save FILE` in an interactive `siliconcraft run` started with `--hermetic` wrote the flow, and a flow file has no place for hermetic mode, so a replay of the file checks the determinism opt-outs, Python hooks and the build id only if it is run with `--hermetic` again. The knobs of `--set` are in the file. Severity: note.",
    },
    CodeInfo {
        code: SESSION_PANICKED,
        summary: "the session of siliconcraft run panicked",
        explanation: "The thread that runs the session of `siliconcraft run` panicked outside a command: while it opened the run directory, wrote to a sink or rewrote `config.lock`. A command that panics is `KRN0004` instead and the session goes on. The message holds the text of the panic; the run ends with exit code 101 and the files of the run directory may be incomplete. This is a bug: report it with the message. Severity: error.",
    },
    CodeInfo {
        code: PHASES_NOT_WRITTEN,
        summary: "phases.json was not written",
        explanation: "The run ended and its result is complete, but `phases.json`, the time of every step phase, could not be written into the run directory. The message holds the cause. The file is a measurement and not a result, so the run does not fail; run with `--no-phases` to leave the file out. Severity: warning.",
    },
    CodeInfo {
        code: STREAM_UNSEEN,
        summary: "the stream does not see the steps of the session",
        explanation: "The `tracing` subscriber of the process (or of the thread that runs the session) has no stream layer, so the steps of the session do not reach it: the loop rows and stops are missing from `events.jsonl` and nothing reaches `stream.jsonl` or the live view. It happens when a program installs its own global subscriber; install it with `sc_app::trace::init_subscriber` or add `sc_app::stream::RunLayer` to it. The session warns once, at the first step that is not seen. Severity: warning.",
    },
    CodeInfo {
        code: STREAM_CAPPED,
        summary: "stream.jsonl reached its size cap",
        explanation: "`stream.jsonl`, the live stream of a run, reached its size cap. From then on it takes only the begin and end of each step, the rows and stops of the loops and the metrics, and a line `stream.capped` marks the point. The open and close lines of phases and units, the counts, the details and the work samples after it are left out and counted in the metric `stream.dropped` at the end of the run. It happens when a step opens a phase for each item of a very long loop. The record (`events.jsonl`, `metrics.parquet`) is not affected; only the live view of `siliconcraft watch` misses the later phases. Severity: warning.",
    },
    CodeInfo {
        code: SERVE_RUN_DIR,
        summary: "the run directory of the server cannot be trusted",
        explanation: "`siliconcraft serve --run DIR` and the client that reads `DIR/session.json` accept only a directory that is not a symbolic link, is owned by the user and is not writable by anyone else, and whose identity does not change while the server runs. The message says which check failed. Create the directory with mode 0700 as the user who runs the server. Severity: error.",
    },
    CodeInfo {
        code: SERVE_BUSY,
        summary: "the run directory is already served",
        explanation: "The lock `DIR/session.lock` is held by another server, or `DIR/session.sock` accepts connections. One run directory has one server. Stop the other server or use another directory. Severity: error.",
    },
    CodeInfo {
        code: SERVE_SESSION_FILE,
        summary: "a session file of the run directory cannot be trusted",
        explanation: "`session.json`, `session.sock` or `session.lock` has the wrong owner, a mode other than 0600, more than one link, is not of the expected kind, is larger than 4096 bytes, names a schema or socket this program does not know, or belongs to a server that is gone (its socket refuses connections or its lock is not held). The message says which. Remove the stale files or start the server again. Severity: error.",
    },
    CodeInfo {
        code: SERVE_IO,
        summary: "the server cannot publish its socket or its record",
        explanation: "Binding or publishing the session socket, or writing `session.json`, failed with an operating system error before the server started to serve. The message names the file and the error. Severity: error.",
    },
    CodeInfo {
        code: SERVE_STOPPED,
        summary: "the server stopped on an I/O error",
        explanation: "The server was serving and its runtime or its listener failed with an error that is not transient, so it stopped, removed its socket and record and exits. The message holds the operating system error. Severity: error.",
    },
    CodeInfo {
        code: SERVE_ACCEPT_RETRY,
        summary: "a connection could not be accepted this time",
        explanation: "Accepting a connection failed with an error that can pass, such as too many open files or an aborted connection. The server waits a moment and goes on; the note comes once for a run of such errors. If it repeats, raise the limit of open files or lower the number of clients. Severity: note.",
    },
    CodeInfo {
        code: SERVE_REBUILD,
        summary: "a live rebuild of the tile pyramid failed",
        explanation: "`siliconcraft serve --live` accepted a command and the pyramid of the new state could not be built, stored or published (a build error, a full disk, or a panic of the builder thread). The server goes on with the view it had; `GET /v1/status` shows the code, the message and the epoch of the view that stayed in `build_error` until a later rebuild succeeds. The message names the cause. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_SCENARIO,
        summary: "a timing command names a scenario the design does not have",
        explanation: "The `scenario` parameter of a timing command names a scenario that the timer does not time. The message names it and lists the scenarios of the design (`timing.scenarios`). Give one of them, or leave `scenario` out for the worst over the scenarios. Severity: error.",
    },
    CodeInfo {
        code: UNIT_ONE_SCENARIO,
        summary: "a design with blocks is read as units, which time the first scenario only",
        explanation: "`timing.drc` and `timing.summary` read a design with a block that several instances use as units: the top with its blocks cut, and each block as a design of its own, with the times at the ports exchanged between them. The exchange times the first scenario only, and the design has more than one scenario (`timing.scenarios`). The message gives the number of scenarios. Run `synthesize -from uniquify -to uniquify` first to give each instance of a block a copy of its own, so that every scenario is timed. Severity: error.",
    },
    CodeInfo {
        code: EXTRACT_LAYER_COUNT,
        summary: "rules and library have different numbers of routing layers",
        explanation: "`route.extract` numbers the routing layers of the library from the bottom (metal 1) and looks up the tables of the rules file by that number. The `LayerCount` of the rules file is not the number of routing layers of the library, so a wire would get the tables of another metal. The message gives both numbers and the routing layers of the library. Use the rules file of the technology of the library. Severity: error.",
    },
    CodeInfo {
        code: EXTRACT_NO_RULES,
        summary: "no extraction rules: no file and none in the library",
        explanation: "`route.extract` and the commands that extract (`route.repair_setup`) take the extraction pattern tables from the loaded library, or from the `rules` file when one is given. The call gives no `rules` and the library was built without tables. Build the library with the `rcx_rules` parameter of `lib.build`, or give the rules file in `rules`. Severity: error.",
    },
    CodeInfo {
        code: WIRE_TABLE_NO_RULES,
        summary: "timing.wire = table and the library has no extraction tables",
        explanation: "`timing.wire = table` estimates the wires from the extraction pattern tables of the loaded library. The library was built without them. Build it with the `rcx_rules` parameter of `lib.build` (the OpenRCX rules file of the technology) or with `rc_model` (an interconnect model file), or time with `timing.wire = steiner`. Severity: error.",
    },
    CodeInfo {
        code: WIRE_TABLE_NO_GRID,
        summary: "timing.wire = table has no global route and no grid to make one on",
        explanation: "With no stored global route (`route.global`) the estimate of `timing.wire = table` routes every net of the placement with the pattern router, on the grid the flow gives `route.global`. The knob `timing.table_tile_um` (the side of a `GCell` in um, above 0) or `timing.table_layer_range` (the lowest and the highest routing layer, two names) is not set. The message names it. Give the values of the `route.global` step of the flow, or run `route.global` before the step. Severity: error.",
    },
    CodeInfo {
        code: WIRE_TABLE_NO_METAL,
        summary: "a layer of the wire table has no metal number or no wire data",
        explanation: "The estimate from the extraction tables numbers the routing layers of the library from the bottom and reads the width of each layer from the tables. A layer of the global route is no routing layer of the library, the tables have no row for its metal, or the model of the library leaves the layer out. The message names the layer. Use the rules file or the model of the technology of the library. Severity: error.",
    },
    CodeInfo {
        code: WIRE_TABLE_NO_WIRE_R,
        summary: "a layer of the wire table has no resistance per um",
        explanation: "The estimate from the extraction tables takes the resistance per um of a layer from the tables, or from the library when the tables have none. Neither gives it for the layer in the message, and a resistance of 0 is never assumed. Give the value with the `lib.build` parameter `layer_rc`, or use a rules file with a `RESOVER` row for the metal. Severity: error.",
    },
    CodeInfo {
        code: WIRE_TABLE_NO_CUT_R,
        summary: "a cut layer of the wire table has no resistance",
        explanation: "The estimate from the extraction tables adds the resistance of the cut layers between the layers of the route to the via stacks. The cut layer in the message has none in the library, and a resistance of 0 is never assumed. Read a technology LEF whose cut layers have a `RESISTANCE`, or give it with `lib.build`. Severity: error.",
    },
    CodeInfo {
        code: WIRE_TABLE_NO_DBU,
        summary: "the library set of the wire table has no database unit per micron",
        explanation: "The estimate from the extraction tables turns the width and the pitch of the layers from database units to um with the database unit of the library set, which is 0 here (a set without a library). A unit of 1000 per um is never assumed. Severity: error.",
    },
    CodeInfo {
        code: WIRE_TABLE_BUILD,
        summary: "the wire table of timing.wire = table cannot be built",
        explanation: "The table could not be made from the placement, the library and the global route; the message gives the first problem (no library, a library whose routing layers are not the metals of the tables, a route read from guides that has no capacity inputs, a layer of the route that the library lacks, an error of the router). Severity: error.",
    },
    CodeInfo {
        code: EXTRACT_OTHER_SOURCE,
        summary: "parameter of the other source of the extraction",
        explanation: "`route.extract` takes the resistance and capacitance from the pattern tables or, with `model`, from an interconnect model file. `rules` and `terms` belong to the tables; `model_corner`, `temp_c`, `layer_map`, `nets`, `coupling` and `spef` belong to a model. The call has a parameter of the source that it does not use. The message names these parameters. Leave them out, or choose the other source. Severity: error.",
    },
    CodeInfo {
        code: EXTRACT_NO_TEMPERATURE,
        summary: "model file without a temperature",
        explanation: "The resistance in an interconnect model file depends on the temperature, and there is no default. The call has `model` and no `temp_c`, or one that is not a finite number. Give the temperature of the RC corner in degrees Celsius. Severity: error.",
    },
    CodeInfo {
        code: EXTRACT_LAYER_MAP,
        summary: "entry of the layer map not usable",
        explanation: "An entry of `layer_map` of `route.extract` is `layer=name`: a routing layer of the library and its name in the model file, or `layer=` for a layer to leave out. The entry has no `=`, its layer is no routing layer of the library, or another entry has the same layer. The message gives the entry. Severity: error.",
    },
    CodeInfo {
        code: EXTRACT_NO_CORNER,
        summary: "model file without the name of a corner",
        explanation: "An interconnect model file has one model for each corner of the technology, and there is no default, also for a file with one. The call has `model` and no `model_corner`. Give the name of the corner in the file; a name that the file does not have (`RCM0301`) lists those it has. Severity: error.",
    },
    CodeInfo {
        code: EXTRACT_MODEL_IN_LIBRARY,
        summary: "source of wire data beside the model of the library",
        explanation: "The library was built with `rc_model`, so the resistance and capacitance of its wires come from that model only. The call of `route.extract` or `route.repair_setup` has a parameter that chooses another source or changes the choices of the build: `rules`, `terms`, `model`, `model_corner`, `temp_c` or `layer_map`. The message names these parameters. Leave them out, or load a library without a model. Severity: error.",
    },
    CodeInfo {
        code: EXTRACT_TWO_MODELS,
        summary: "corners of one RC corner with different wire models",
        explanation: "Two corners of the design read the parasitics of the same RC corner, and their libraries have different models of the wires, or one has none: another corner of the file, another temperature or another file. One set of networks cannot have both. The message names the two corners. Give each corner an RC corner of its own, or build the libraries with the same `rc_model`. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_POWER_SCENARIO,
        summary: "power.report names a scenario the design does not have",
        explanation: "The `scenario` parameter of `power.report` names a scenario that the timer does not time. The message names it and lists the scenarios of the design (`timing.scenarios`). Give one of them, or leave `scenario` out to report every scenario. Severity: error.",
    },
    CodeInfo {
        code: POWER_NETS_OUT,
        summary: "power.report cannot write its net activity file",
        explanation: "The file that `nets_out` of `power.report` names cannot be created or written. The message gives the path and the reason of the system. Severity: error.",
    },
    CodeInfo {
        code: STEP_ONE_CORNER,
        summary: "a step uses one corner of a design that has more",
        explanation: "The design has more than one corner, and the step works on the first one only: it reads its timing from the first corner. The message names the step and the corner. The result is right for that corner and is not checked against the others. Run `timing.slack` or `timing.summary` for the others. Severity: note.",
    },
    CodeInfo {
        code: SERVED_NO_FILE,
        summary: "a served request asks for a file to be written",
        explanation: "A command that a viewer server runs on the result of a job of the view (`route.check`) was asked with a parameter that writes a file (`violations_out`). The server writes no file, so the request is refused with `400`. Leave the parameter out, or run the command in a session. Severity: error.",
    },
    CodeInfo {
        code: SERVED_DRC_NOT_RUN,
        summary: "the markers of a rule check of the served view that is not ready",
        explanation: "`design.find` or `design.object` was asked for the markers of a scope (`under: drc:<scope>`, `marker:<scope>/<n>`) on a served view whose rule check of that scope is not ready: it has not run, it is running, or it failed. The server answers `409`. Run the check (`route.check` with that scope on the view) and ask again when its job is `ready`. Severity: error.",
    },
    CodeInfo {
        code: SERVED_TIMER_LOST,
        summary: "the timer of the served view was lost in a panic",
        explanation: "A request panicked while it used the timer of the served view, which may have left the timer half updated, so the timer is dropped and the state of the timer is `failed`. Every timing request answers with that state until the timer is built again (`POST /v1/{cid}/job/timing/rerun`). Severity: error.",
    },
    CodeInfo {
        code: SERVED_TIMING_NO_CLOCK,
        summary: "the served design cannot be timed: no clock",
        explanation: "The timing routes of `siliconcraft serve` build one timer per content id. The checkpoint has no timing constraints, or its constraints define no clock, so no endpoint has a capture clock and there is nothing to report. The state of the timer is `unavailable` with this code and the message says which of the two it is. Read an SDC file that defines a clock (`io.read_sdc`) before the checkpoint is written. Severity: error.",
    },
    CodeInfo {
        code: SERVED_ROUTE_NONE,
        summary: "the served design has no global route",
        explanation: "The route map of `siliconcraft serve` draws the demand and the capacity of the routing grid of the stored global route (`route.global`, or `io.read_guides` for a route of another tool). The checkpoint has none, so there is nothing to show. The state of the route map is `unavailable` with this code. Run `route.global` before the checkpoint is written. Severity: error.",
    },
    CodeInfo {
        code: SERVED_ROUTE_STALE,
        summary: "the capacity of the served design is not the one its route was planned on",
        explanation: "The route map of `siliconcraft serve` makes the capacity of the routing grid again from the design with the inputs `route.global` recorded in the route, and compares it with what the router planned on. It checks the columns, rows and layers of the grid and a digest of the free tracks of every GCell on every layer. Either differs, so the design changed after the route (a cell or macro moved, a blockage or special wiring changed, cells were added) and the demand cannot be shown against that capacity. Run `route.global` again on the design. Severity: error.",
    },
    CodeInfo {
        code: SERVE_START,
        summary: "the server cannot start a thread, catch signals or serve with these options",
        explanation: "`siliconcraft serve` could not start one of its threads (the session worker, the pyramid builder or the signal watcher) or register the handlers for SIGINT and SIGTERM, so it stops before it serves; the message then holds the operating system error. A program that starts the server for a live session with the tiles built on request gets it too: a live session needs the whole pyramid. Severity: error.",
    },
    CodeInfo {
        code: SERVE_KNOB_UNREAD,
        summary: "a --set knob of siliconcraft serve is read by nothing the view runs",
        explanation: "`siliconcraft serve --set` gives one set of knob values to the timer of the view and to every command of the view that the server may run. The knob exists, but no servable command lists it (or its namespace) in its knobs and the timer does not read it, so it changes nothing that the view answers. The message names the knob. With `--live` the knob still reaches the commands of the session. Severity: note.",
    },
    CodeInfo {
        code: SERVE_PYRAMID,
        summary: "the tile pyramid of the checkpoint cannot be built or stored",
        explanation: "`siliconcraft serve` builds the pyramid of the checkpoint into `DIR/tiles/` when no sidecar of the same checkpoint and builder version exists, and the build, the write or the rename failed. The message names the file and the error. Severity: error.",
    },
    CodeInfo {
        code: SERVE_PYRAMID_REBUILT,
        summary: "a pyramid sidecar was left out and built again",
        explanation: "`DIR/tiles/` holds a file of the name of the pyramid of this checkpoint that does not open as a tile archive, so it is replaced by a new build. The message names the file and the reason. Severity: note.",
    },
    CodeInfo {
        code: FACT_MISSING,
        summary: "a step requires a design fact that does not hold",
        explanation: "A command or hook of a step requires a design fact, such as `netlist` or `placed`, that no earlier step on its input chain has provided, or that a later step has invalidated. The facts are derived from the root of the flow, so the check does not depend on `--from`. The message names the step and the fact, and the nearest step on the input chain whose contract provides the fact, or says that a step on another branch provides it. Add a step that provides the fact or move the step. Severity: error.",
    },
    CodeInfo {
        code: FACT_DISABLED,
        summary: "a disabled step would provide a fact that a later step requires",
        explanation: "A step is disabled, and a later step on its input chain requires a design fact that the disabled step or one of its hooks would provide. A disabled step passes its input through, so the fact does not hold. The code is used only if the fact would hold at the later step once the disabled step is enabled; if an enabled step in between invalidates it, `APP0701` applies. This code takes precedence over `APP0701`. Enable the disabled step or disable the later step. The message names both steps and the fact. Severity: error.",
    },
    CodeInfo {
        code: FACT_RECORDED,
        summary: "the facts recorded for a step differ from its contract",
        explanation: "After a step ran, the facts the runner recorded in its checkpoint are not the facts derived from the contracts of the flow. The same code is used when the runner loads the input of a step in the middle of a run and the stored checkpoint records other facts than the contracts derive. This is a bug in the runner or the checkpoint store, not a problem of the flow. Report it with the run directory. Severity: error.",
    },
    CodeInfo {
        code: FACT_RESUME,
        summary: "the facts of a resume input differ from the facts derived from the flow",
        explanation: "A run that starts at a later step resumes from a checkpoint of an earlier run. The facts recorded in that checkpoint differ from the facts the flow derives from its root, so the earlier run used another flow or other command contracts. Run the earlier steps again with this flow, or resume from a run of the same flow. Severity: error.",
    },
    CodeInfo {
        code: CONTRACT_MISSING,
        summary: "the contracts hold no facts for a step",
        explanation: "The runner needs the facts that the contracts derive for a step, but the prepared run holds none for it. The prepared run must come from `prepare` for the same flow. This is a bug in the caller. Severity: error.",
    },
    CodeInfo {
        code: START_ROOT,
        summary: "a start input was given for a step without an input",
        explanation: "The runner got a loaded input to start from, but the first selected step is the root of the flow and works on an empty design. Pass no start input, or select a step that has an input step. Severity: error.",
    },
    CodeInfo {
        code: TIE_SPLIT_SKIPPED,
        summary: "a tie net was not split",
        explanation: "`place.split_ties` found a tie net it must not change: another output or a bidirectional pin drives it, an input or bidirectional port is on it, a pin on it is of an instance of a module (its direction is not known), or the tie cell is fixed. Splitting would move a load away from a second driver or change a cell the user fixed, so the net is left as it is. The message names the net and the reason. Severity: note.",
    },
    CodeInfo {
        code: EQUIV_KNOB_DEFAULT,
        summary: "an equivalence knob has the value of its default",
        explanation: "A knob `equiv.*` has the value of its default, so the run uses it as stated in the message. The knobs cannot tell a value that was given from the default, so a value that was given and equals the default is noted too. Set the knob to choose another value. Severity: note.",
    },
    CodeInfo {
        code: EQUIV_FILE,
        summary: "a file of the equivalence command cannot be written",
        explanation: "An equivalence command cannot create its output directory or write the Word IR text or the request bundle there. The message names the file and the cause. Severity: error.",
    },
    CodeInfo {
        code: EQUIV_NO_GOLDEN,
        summary: "the design holds no frozen Word IR",
        explanation: "`equiv.frontend` checks the frozen copy of the Word IR that `elaborate` makes, and the design has none. Run `elaborate` first. Severity: error.",
    },
    CodeInfo {
        code: EQUIV_NO_BUNDLE,
        summary: "the design holds no record of the elaboration request",
        explanation: "`equiv.frontend` runs the slang worker on the exact request that `elaborate` sent for the frozen Word IR, so that it checks the RTL the Word IR came from. The design has the frozen Word IR but not that request, for example because it was made by an earlier build. Run `elaborate` again. Severity: error.",
    },
    CodeInfo {
        code: EQUIV_NO_LIBERTY,
        summary: "the netlist check is given no Liberty file",
        explanation: "`equiv.netlist` reads the cells of the netlist from the Liberty files of its `liberty` parameter, and the list is empty. Name the Liberty files of the library the netlist was mapped to. Severity: error.",
    },
    CodeInfo {
        code: EQUIV_NETLIST_NO_BUNDLE,
        summary: "the design holds no RTL request for the netlist check",
        explanation: "`equiv.netlist` maps the RTL from the exact request that `elaborate` sent to the slang worker, kept in the design, and the design has none: it was not elaborated in this flow (for example a netlist read with `io.read_verilog`) or by an earlier build. Run `read` and `elaborate` in the flow before the check. Severity: error.",
    },
    CodeInfo {
        code: EQUIV_CLOCKS_FROM,
        summary: "the clocks of the check come from the constraints",
        explanation: "`equiv.clock` is empty, so the equivalence check takes the ports of every `create_clock` in the constraints of the design as the clocks of the run, each with both edges. The message names the constraint files and the ports, and the clocks that are on no port (a virtual clock, a clock on a pin), which are left out. Give `equiv.clock` to name the clocks yourself. Severity: note.",
    },
    CodeInfo {
        code: EQUIV_CLOCK_SOURCE,
        summary: "a clock source in the constraints is no port name",
        explanation: "`equiv.clock` is empty, so the equivalence check takes the clocks from `create_clock` in the constraints. It reads port names, and the source of this clock is a pattern or a query with an option. The message names the clock and the source. Give the clocks in `equiv.clock`, or write the port name in the constraint. Severity: error.",
    },
    CodeInfo {
        code: PARAM_LABEL,
        summary: "command parameter is named `label`",
        explanation: "A command declares a parameter `label`. Flow scripts add `label` to every command of the call table: it sets the last part of the step path of a call. A command parameter of that name could not be told apart from it. Rename the parameter. Severity: error.",
    },
    CodeInfo {
        code: PARAM_KNOBS,
        summary: "command parameter is named `knobs`",
        explanation: "A command declares a parameter `knobs`. Every call of a Tcl flow script takes the option `-knobs`, the knobs of that call alone, so a command parameter of that name could not be told apart from it. Rename the parameter. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_FLOW_OPTION,
        summary: "a run option of TOML flows is given with a flow script",
        explanation: "`--from`, `--to`, `--input-run` and `-i` select or resume the steps of a TOML flow. A flow script is one run with no step list to select from: `checkpoint.save` and `checkpoint.load` in the script are its only resume. Leave the option out. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_UNKNOWN_COMMAND,
        summary: "a script call names no command",
        explanation: "A flow script called a command that is not in the call table, which holds every registry command. The message names the command and the position names the call in the script. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_UNKNOWN_PARAM,
        summary: "a script call passes an unknown parameter",
        explanation: "A flow script passed a parameter that the command does not have. The call table entry of a command lists its parameters and `label`; `siliconcraft help <command>` shows them. The position names the call in the script. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_PARAM_TYPE,
        summary: "a script call passes a value of the wrong type",
        explanation: "A flow script passed a value that does not fit the type of the parameter in the call table (a bool, an integer, a number, a string, one of a set of names, a list of one of these, or a value the command reads as JSON), or that the command does not accept. The message names the parameter and the type. The position names the call in the script. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_PARAM_MISSING,
        summary: "a script call leaves out a required parameter",
        explanation: "A flow script called a command without a parameter that has no default. The message names the parameter. The position names the call in the script. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_PARAM_TWICE,
        summary: "a script call passes a parameter twice",
        explanation: "A flow script passed one parameter more than once in one call. Pass it once. The position names the call in the script. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_NAME,
        summary: "a label or procedure name is not a step path segment",
        explanation: "The step path of a script call is made of the names of the enclosing procedures, then the command or its `label`. Each of these names is one segment of a step path: lower-case letters, digits and underscores, starting with a letter. The message names the name. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_CALL_LIMIT,
        summary: "a script made more calls than its limit",
        explanation: "A flow script made more calls (commands, `checkpoint.save` and `checkpoint.load`) than the call limit of the run, which stops a script that loops without end. The message names the limit. The error is fatal (`ScriptError::fatal`): a front end does not let the script catch it. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_KNOB_UNKNOWN,
        summary: "a script reads a knob that is not registered",
        explanation: "A flow script read a knob with `knob NAME` that the registry does not have. `siliconcraft help knob` lists the knobs. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_SOURCE_OUTSIDE,
        summary: "a script sources a file outside its folders",
        explanation: "A flow script may source files only under the folder of the script and the library folders named on the command line (`siliconcraft run --library-folder DIR`). The message names the file. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_NOT_TEXT,
        summary: "a flow script is not UTF-8 text",
        explanation: "A flow script or a file it sources holds bytes that are not UTF-8 text. The message names the file. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_VALUE_RANGE,
        summary: "a command output integer does not fit a script integer",
        explanation: "A script value holds integers from -2^63 to 2^63 - 1, and the output of a command holds a larger one. The message names the step. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_RESTORE,
        summary: "the design was lost after a failed script call",
        explanation: "A failed call of a flow script puts back the design it started from. That failed, so the design in memory is not one the script can go on with, and every later call of the run gives this error. The error is fatal (`ScriptError::fatal`): a front end does not let the script catch it. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_CHECKPOINT_NAME,
        summary: "a checkpoint name of a script is not valid",
        explanation: "`checkpoint.save` names the checkpoint with dot-separated segments of lower-case letters, digits and underscores, each starting with a letter, like a step path. The message names the name. Severity: error.",
    },
    CodeInfo {
        code: PASS_KNOB,
        summary: "a pass reads a knob outside the namespaces of its command",
        explanation: "A pass of the default pipeline of a command lists a knob (`PassMeta::knobs`) that no knob namespace of the command (`CommandMeta::knobs`) covers, so the step hash would not hold the value the pass reads. Add the namespace to the command or take the knob out of the pass. The message names the command, the pass and the knob. Severity: error.",
    },
    CodeInfo {
        code: PASS_CODE,
        summary: "a pass raises a code its command does not list",
        explanation: "A pass of the default pipeline of a command lists a diagnostic code (`PassMeta::codes`) that is not in the diagnostics of the command (`CommandMeta::diagnostics`), so help would not show a code the step can raise. Add the code to the command. The message names the command, the pass and the code. Severity: error.",
    },
    CodeInfo {
        code: PASS_PHASE,
        summary: "a pass opens a phase its command does not list",
        explanation: "A pass of the default pipeline of a command lists a phase (`PassMeta::phases`) that is neither a phase nor an optional phase of the command, so the terminal view would not show it. Add the phase to the command. The message names the command, the pass and the phase. Severity: error.",
    },
    CodeInfo {
        code: PASS_WRITES,
        summary: "a pass writes a part the contract of its command does not cover",
        explanation: "A pass of the default pipeline of a command writes a part (`PassMeta::writes`, a fact) that the command neither requires, provides nor invalidates, so the contract of the step would not say the design changes there. Add the fact to the contract of the command. The message names the command, the pass and the fact. Severity: error.",
    },
    CodeInfo {
        code: PASS_OPTION_TWICE,
        summary: "a pass names an option twice",
        explanation: "The option table of a pass (`PassMeta::options`) has one option name twice. An option is one name for one knob. The message names the pass and the option. Severity: error.",
    },
    CodeInfo {
        code: PASS_OPTION_KNOB,
        summary: "a pass option sets a knob that is not known or not declared by the pass",
        explanation: "The option table of a pass gives an option the full name of a knob that no knob of the registry has, or that no entry of the knobs of the pass (`PassMeta::knobs`) covers. Fix the name or add the knob to the pass. The message names the pass, the option and the knob. Severity: error.",
    },
    CodeInfo {
        code: PASS_OPTION_CLASS,
        summary: "a pass option sets a knob that is not semantic",
        explanation: "The option table of a pass gives an option the name of a knob that is not semantic, or a run knob (`run.*`) or a diagnostics knob (`diag.*`). Such a knob does not belong in the step key and cannot be set for one pass. Set it for the whole run. The message names the pass, the option and the knob. Severity: error.",
    },
    CodeInfo {
        code: PASS_OPTION_REPLAYED,
        summary: "a pass option sets a knob that another command replays",
        explanation: "The option table of a pass gives an option the name of a knob that `synth.check` reads to replay what the pass did (`equiv.*`, `synth.seq_constprop`, `synth.scorr`, `synth.clock_gating.enable`, and the knobs of `synth.word` but `synth.word.canonicalize_undef`, which no command that replays a pass reads). The two commands must read one value, so the knob stays a flow or step knob. The message names the pass, the option and the knob. Severity: error.",
    },
    CodeInfo {
        code: PASS_FACTS,
        summary: "the facts of a command differ from those of its passes",
        explanation: "The facts derived from the prologue of a command, the passes of its default pipeline and its epilogue (the walk of `sc-pass`) are not the facts the command declares with `with_facts`. Make the two agree: the frame facts of the command and the facts of its passes are the one source. The message names the command and the list that differs. Severity: error.",
    },
    CodeInfo {
        code: PASS_CHECK_KNOB,
        summary: "the check of a pass names a knob the pass does not declare",
        explanation: "The check of a pass (`PassMeta::check`) names a knob for its pattern count or its conflict budget that no knob of the registry has, or that no entry of the knobs of the pass covers. Fix the name or add the knob to the pass. The message names the pass and the knob. Severity: error.",
    },
    CodeInfo {
        code: PASS_FACT_ORDER,
        summary: "a pass requires a fact that an earlier part of its command broke",
        explanation: "In the prologue, the passes and the epilogue of a command, a part requires a fact that an earlier part broke and no part made again, so no run can satisfy the pipeline. Reorder the passes or make the fact again. The message names the command and the fact. Severity: error.",
    },
    CodeInfo {
        code: PASS_EXEMPT,
        summary: "a pass without a check gives no reason",
        explanation: "A pass of the default pipeline of a command has the check kind `Exempt` with an empty reason, so help would not say why nothing compares its result. Give the reason, or give the pass a check. The message names the command and the pass. Severity: error.",
    },
    CodeInfo {
        code: PASS_ID,
        summary: "a pass id is not a lower case name",
        explanation: "The id of a pass (`PassMeta::name`) is not made of lower case letters, digits and underscores starting with a letter. It is the name in the metrics `<prefix>.<pass>.*`. The message names the command and the id. Severity: error.",
    },
    CodeInfo {
        code: PASS_ID_TWICE,
        summary: "a pass is in a pipeline twice",
        explanation: "Two passes of the default pipeline of a command have one id and the pass is not repeatable (`PassMeta::repeatable`), so their metrics would collide. The message names the command and the id. Severity: error.",
    },
    CodeInfo {
        code: PASS_AFTER,
        summary: "a pass is run before a pass it consumes",
        explanation: "A pass lists in `PassMeta::after` a pass that is not earlier in the default pipeline of its command. The pass consumes the result of the listed one, so it must run after it. The message names the command, the pass and the missing one. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_SCRIPT_RESERVED,
        summary: "command has the name of a flow script function",
        explanation: "A command is registered under a name that the flow script core gives one of its own functions (`checkpoint.save`, `checkpoint.load`, `knob`, `source`, `print`). A front end could not tell the two apart. Rename the command. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_CANCELLED,
        summary: "a script call after the run was cancelled",
        explanation: "The run of a flow script was cancelled (for example with Ctrl-C), so the core refuses every later call with this error. It ends the script: the error is fatal (`ScriptError::fatal`), and a front end does not let the script catch it. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_TCL_UNSUPPORTED,
        summary: "a Tcl command that flow scripts do not support",
        explanation: "A Tcl flow script used a command of the Tcl 8.6 command list that flow scripts leave out: a host service (files, processes, sockets, channels, the clock, the event loop, loading, packages, child interpreters) or a command the interpreter does not have. The message names the command; the Tcl coverage page lists every command. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_TCL_DEPTH,
        summary: "a Tcl flow script nests too deep",
        explanation: "A Tcl flow script nested commands (procedure calls, bodies and command substitutions) deeper than the recursion limit of the Tcl front end, which the message names. The error ends the script: `catch` and `try` do not stop it. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_TCL_ERROR,
        summary: "a Tcl flow script ended with a Tcl error",
        explanation: "A Tcl flow script ended with a Tcl error that no call raised: `error` or `throw` in the script, a syntax error, a wrong number of arguments or a bad value of a Tcl command. The message is the Tcl message; the payload holds the Tcl stack (`errorInfo`) and the error code. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_ARG_RANGE,
        summary: "a script integer argument out of range",
        explanation: "A script call passes an integer to a parameter, and the integer is outside -2^63 to 2^63 - 1, the range of a script integer. The message names the parameter and the command. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_TCL_WORD,
        summary: "a word of a Tcl command call is not an option",
        explanation: "A call of a registry command in a Tcl flow script takes only options: `-name value`, or a bare `-name` for a bool that is true. The message names the word that is not an option and the command. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_TCL_NESTING,
        summary: "a Tcl flow script nests too deep for the interpreter",
        explanation: "A Tcl flow script nested more than the interpreter allows: more than 1000 command substitutions in one text, or more nested evaluations, substitutions and expression operators than its recursion limit. The interpreter stops before its stack runs out; the script can catch the error. The message names the limit. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_TCL_SIZE,
        summary: "a Tcl command of a flow script makes a value too large",
        explanation: "A Tcl command of a flow script would make a string longer than 2^31 - 1 bytes, a list longer than 2^28 - 1 elements or an integer longer than 8 · (2^31 - 1) bits (the limits of Tcl 8.6), for example `string repeat` or `lrepeat` with a huge count. The interpreter refuses before it allocates; the script can catch the error. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_TCL_RESERVED,
        summary: "a Tcl procedure takes the name of a command of flow scripts",
        explanation: "A Tcl flow script defines (`proc`) or renames (`rename`) a procedure to the name of a command that flow scripts provide: a registry command, a function of the core (`checkpoint.save`, `checkpoint.load`, `knob`, `source`, `print`) or a Tcl command the front end implements (`puts`, `parray`, `glob`, `while`, `for`, `info`, `proc`, `rename`). The procedure would never run, so it is refused. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_KNOB_SET_UNKNOWN,
        summary: "a script sets a knob that is not registered",
        explanation: "A flow script set a knob with `knob set` that the registry does not have. `siliconcraft help knob` lists the knobs. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_KNOB_RUN_LEVEL,
        summary: "a script sets a knob of the whole run",
        explanation: "A flow script set a knob with `knob set` that applies to the whole run, such as `run.threads`: the run builds its thread pool once, before the script starts. Give the knob with `--set` on the command line. The message names the knob. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_TCL_KNOBS,
        summary: "the knobs of a Tcl call are not name and value pairs",
        explanation: "The option `-knobs` of a call in a Tcl flow script takes a dict: knob names and values in pairs, such as `-knobs {place.global.target_density 0.6}`. The value given is not a list of an even length, or the option has no value. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_GLOB_OUTSIDE,
        summary: "a glob of a Tcl flow script reads outside its folders",
        explanation: "`glob` in a Tcl flow script lists files only under the folder of the script and the library folders named on the command line (`siliconcraft run --library-folder DIR`), as `source` reads them. A folder of the pattern, after links are resolved, is outside them. The message names the folder. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_GLOB_OPTION,
        summary: "a glob option that flow scripts do not support",
        explanation: "`glob` in a Tcl flow script takes the options `-directory`, `-nocomplain`, `-types` with `f` or `d`, and `--`. The message names the option it does not take. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_GLOB_LIMIT,
        summary: "a glob of a Tcl flow script matches too many paths",
        explanation: "A `glob` in a Tcl flow script matched, or read, more paths than its bound, which the message names. The bound keeps the time and memory of a pattern small. Use a narrower pattern. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_GLOB_NONE,
        summary: "a glob of a Tcl flow script matches nothing",
        explanation: "A `glob` in a Tcl flow script matched no file or folder, as Tcl's `glob` fails then. The message names the patterns. Give `-nocomplain` to get an empty list instead. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_FOLDER_NO_SCRIPT,
        summary: "a library folder is given without a flow script",
        explanation: "`--library-folder` of `siliconcraft run` names a folder that `source` and `glob` of a flow script may read. The run has a TOML flow or no flow, and neither reads files that way, so the option has no effect. Leave the option out, or run a flow script. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_CANCEL_SAVED,
        summary: "a cancelled flow script run saved its design",
        explanation: "The run of a flow script was cancelled while a step ran, and the step ended well with the result it had reached (as `route.detailed` does with its best state). The script makes no more calls, so the design in memory is written to the checkpoints of the run folder under the path of that step, as the run of a TOML flow stores the step. Load it with `checkpoint.load`. Severity: note.",
    },
    CodeInfo {
        code: SCRIPT_PRINT,
        summary: "a line a flow script printed",
        explanation: "A flow script printed a line. The run log records it as this note, with the line as the message. Severity: note.",
    },
];

/// The code tables of the five equivalence crates that raise codes, from `fc_equiv::ALL_CODES`.
fn equiv_codes() -> Vec<CrateCodes> {
    vec![
        CrateCodes {
            krate: "fc-equiv",
            about: "The equivalence run (`EQV0001` to `EQV0099`).",
            codes: &fc_equiv::ALL_CODES[0..1],
        },
        CrateCodes {
            krate: "fc-rtl",
            about: "The equivalence RTL mapping (`EQV0100` to `EQV0199`).",
            codes: &fc_equiv::ALL_CODES[1..2],
        },
        CrateCodes {
            krate: "craft-word-model",
            about: "The equivalence Word IR mapping (`EQV0200` to `EQV0299`).",
            codes: &fc_equiv::ALL_CODES[2..3],
        },
        CrateCodes {
            krate: "craft-model",
            about: "The equivalence model (`EQV0300` to `EQV0399`).",
            codes: &fc_equiv::ALL_CODES[3..4],
        },
        CrateCodes {
            krate: "fc-netlist",
            about: "The equivalence netlist mapping (`EQV0400` to `EQV0499`).",
            codes: &fc_equiv::ALL_CODES[4..5],
        },
    ]
}

/// The codes of every crate that has any, in a fixed order: the platform crates from the lowest
/// layer up, then the equivalence group (`EQV`, in the order of `fc_equiv::ALL_CODES`), then
/// `sc-app` last. A group of crates with one prefix is registered together, as a block.
#[must_use]
#[allow(clippy::too_many_lines, reason = "one table entry per crate")]
pub fn registered() -> Vec<CrateCodes> {
    let mut all = vec![
        CrateCodes {
            krate: "craft-api",
            about: "Commands, knobs and metrics (`API`).",
            codes: &[craft_api::diag::CODES],
        },
        CrateCodes {
            krate: "craft-kernel",
            about: "Kernel building blocks, backends and budgets (`KRN`).",
            codes: &[craft_kernel::CODES],
        },
        CrateCodes {
            krate: "craft-format",
            about: "File access (`IO`).",
            codes: &[craft_format::CODES],
        },
        CrateCodes {
            krate: "craft-liberty",
            about: "The Liberty reader (`LIB`).",
            codes: &[craft_liberty::CODES],
        },
        CrateCodes {
            krate: "craft-verilog",
            about: "The Verilog reader (`VLG0001` to `VLG0006`).",
            codes: &[craft_verilog::CODES],
        },
        CrateCodes {
            krate: "sc-bookshelf",
            about: "The Bookshelf reader (`BKS0001` to `BKS0007`, `BKS0110` to `BKS0112`, `BKS0118`).",
            codes: &[sc_bookshelf::CODES],
        },
        CrateCodes {
            krate: "sc-routefmt",
            about: "The route guide (`GDE`) and the ISPD 2008 and ISPD 2024 global routing (`IGR`) formats.",
            codes: &[sc_routefmt::CODES],
        },
        CrateCodes {
            krate: "sc-gds",
            about: "The GDS record encoding, layer map reader and cell stream scanner (`GDS0001` to `GDS0007`, `GDS0010`).",
            codes: &[sc_gds::CODES],
        },
        CrateCodes {
            krate: "sc-def",
            about: "The DEF reader (`DEF0001` to `DEF0019`).",
            codes: &[sc_def::CODES],
        },
        CrateCodes {
            krate: "craft-lef",
            about: "The LEF reader (`LEF`).",
            codes: &[craft_lef::CODES],
        },
        CrateCodes {
            krate: "sc-sdc",
            about: "The SDC reader and writer (`SDC`).",
            codes: &[sc_sdc::CODES],
        },
        CrateCodes {
            krate: "sc-io",
            about: "The database loaders and writers (`BKS`, `DEF`, `GDS`, `VLG`).",
            codes: &[sc_io::CODES],
        },
        CrateCodes {
            krate: "sc-spef",
            about: "The SPEF reader and writer (`SPF`).",
            codes: &[sc_spef::codes::CODES],
        },
        CrateCodes {
            krate: "sc-sdf",
            about: "The SDF writer (`SDF`).",
            codes: &[sc_sdf::codes::CODES],
        },
        CrateCodes {
            krate: "sc-saif",
            about: "The SAIF reader (`SAF`).",
            codes: &[sc_saif::codes::CODES],
        },
        CrateCodes {
            krate: "sc-upf",
            about: "The UPF reader (`UPF`).",
            codes: &[sc_upf::codes::CODES],
        },
        CrateCodes {
            krate: "sc-replay",
            about: "The replay of a simulation trace on a netlist (`RPL`).",
            codes: &[sc_replay::codes::CODES],
        },
        CrateCodes {
            krate: "craft-wave",
            about: "The VCD and FST reader (`WAV`).",
            codes: &[craft_wave::codes::CODES],
        },
        CrateCodes {
            krate: "sc-rckit",
            about: "The reader of interconnect model files (`RCM`).",
            codes: &[sc_rckit::CODES],
        },
        CrateCodes {
            krate: "sc-rcx-rules",
            about: "The OpenRCX rules reader (`RCX`).",
            codes: &[sc_rcx_rules::codes::CODES],
        },
        CrateCodes {
            krate: "sc-extract",
            about: "The extraction of RC networks (`EXT`).",
            codes: &[sc_extract::CODES],
        },
        CrateCodes {
            krate: "craft-db",
            about: "The database (`DB`) and the `.sclib` reader and writer (`SCL`).",
            codes: &[craft_db::CODES, craft_db::library::format::CODES],
        },
        CrateCodes {
            krate: "sc-libbuild",
            about: "The lib build (`LB`).",
            codes: &[sc_libbuild::codes::CODES],
        },
        CrateCodes {
            krate: "sc-tiles",
            about: "The tile pyramid (`TIL`).",
            codes: &[sc_tiles::codes::CODES],
        },
        CrateCodes {
            krate: "craft-word",
            about: "The Word IR (`WRD`).",
            codes: &[craft_word::CODES],
        },
        CrateCodes {
            krate: "craft-lean",
            about: "The Lean export of the Word IR (`WLN`).",
            codes: &[craft_lean::codes::CODES],
        },
        CrateCodes {
            krate: "craft-aiger",
            about: "AIGER reading and writing (`BIT`).",
            codes: &[craft_aiger::CODES],
        },
        CrateCodes {
            krate: "sc-blif",
            about: "BLIF reading (`BLF`).",
            codes: &[sc_blif::CODES],
        },
        CrateCodes {
            krate: "craft-bit",
            about: "The Bit IR and the AIGER conversions (`BIT`).",
            codes: &[craft_bit::CODES],
        },
        CrateCodes {
            krate: "craft-worker",
            about: "Worker processes (`WRK`).",
            codes: &[craft_worker::CODES],
        },
        CrateCodes {
            krate: "craft-sat",
            about: "SAT solving (`SAT`).",
            codes: &[craft_sat::CODES],
        },
        CrateCodes {
            krate: "craft-bv",
            about: "The bit-vector solver (`SBV`).",
            codes: &[craft_bv::cadical::CODES, craft_bv::solve::CODES],
        },
        CrateCodes {
            krate: "sc-check",
            about: "The simulation and SAT self-checks (`CHK`).",
            codes: &[sc_check::CODES],
        },
        CrateCodes {
            krate: "sc-synth",
            about: "The synthesis passes (`SYN`).",
            codes: &[sc_synth::CODES],
        },
        CrateCodes {
            krate: "sc-ctree",
            about: "The clock tree record (`CTR`).",
            codes: &[sc_ctree::CODES],
        },
        CrateCodes {
            krate: "sc-dft",
            about: "Design for test: the scan record and the rule check (`DFT`).",
            codes: &[sc_dft::CODES],
        },
        CrateCodes {
            krate: "sc-power-intent",
            about: "The power intent record and the read of UPF files (`PWI`).",
            codes: &[sc_power_intent::CODES],
        },
        CrateCodes {
            krate: "sc-pins",
            about: "The I/O pin rules and slots (`PIN`).",
            codes: &[sc_pins::CODES],
        },
        CrateCodes {
            krate: "sc-cts",
            about: "Clock tree building (`CTS`).",
            codes: &[sc_cts::CODES],
        },
        CrateCodes {
            krate: "sc-buffer",
            about: "The shared buffering: stage trees (`BUF`).",
            codes: &[sc_buffer::CODES],
        },
        CrateCodes {
            krate: "sc-size",
            about: "The sizing bound model (`SIZ`).",
            codes: &[sc_size::CODES],
        },
        CrateCodes {
            krate: "sc-steiner",
            about: "The Steiner tree builder (`STN`).",
            codes: &[sc_steiner::CODES],
        },
        CrateCodes {
            krate: "sc-grid",
            about: "The tile grid and the routing capacity (`GRD`).",
            codes: &[sc_grid::CODES],
        },
        CrateCodes {
            krate: "sc-route",
            about: "The routing estimate (`RTE`).",
            codes: &[sc_route::CODES],
        },
        CrateCodes {
            krate: "sc-drc",
            about: "The design rule checker (`DRC`).",
            codes: &[sc_drc::CODES],
        },
        CrateCodes {
            krate: "sc-opt",
            about: "The buffering stage (`OPT`).",
            codes: &[sc_opt::CODES],
        },
        CrateCodes {
            krate: "sc-timing",
            about: "The timer (`TIM`).",
            codes: &[sc_timing::CODES],
        },
        CrateCodes {
            krate: "sc-power",
            about: "The power analysis (`PWR`).",
            codes: &[sc_power::CODES],
        },
        CrateCodes {
            krate: "craft-frontend",
            about: "The RTL frontend (`RTL`).",
            codes: &[craft_frontend::CODES],
        },
        CrateCodes {
            krate: "sc-place",
            about: "Placement (`PLC`).",
            codes: &[sc_place::CODES],
        },
        CrateCodes {
            krate: "sc-floorplan",
            about: "The floorplan (`FLP`).",
            codes: &[sc_floorplan::CODES],
        },
        CrateCodes {
            krate: "sc-macro",
            about: "Automatic macro placement (`MAC`).",
            codes: &[sc_macro::CODES],
        },
        CrateCodes {
            krate: "sc-bundle",
            about: "The placement bundle (`BND`).",
            codes: &[sc_bundle::codes::CODES],
        },
        CrateCodes {
            krate: "sc-blocks",
            about: "The floorplan constraints over a hierarchy (`BLK`).",
            codes: &[sc_blocks::CODES],
        },
    ];
    all.extend(equiv_codes());
    all.push(CrateCodes {
        krate: "craft-cmd-base",
        about: "Shared items of the command crates (`APP`).",
        codes: &[craft_cmd_base::CODES],
    });
    all.push(CrateCodes {
        krate: "sc-cmd-pass",
        about: "The generic pass commands (`PCM`).",
        codes: &[sc_cmd_pass::CODES],
    });
    all.push(CrateCodes {
        krate: "sc-cmd-io",
        about: "The commands that read and write design files (`APP`).",
        codes: &[sc_cmd_io::CODES],
    });
    all.push(CrateCodes {
        krate: "sc-cmd-synth",
        about: "The synthesis, the `uniquify` stage of `synthesize` and design for test commands (`APP`).",
        codes: &[sc_cmd_synth::CODES],
    });
    all.push(CrateCodes {
        krate: "sc-cmd-view",
        about: "The design inspection and hierarchy view commands (`APP`).",
        codes: &[sc_cmd_view::CODES],
    });
    all.push(CrateCodes {
        krate: "sc-app",
        about: "The registry and the application (`APP`).",
        codes: &[CODES],
    });
    all
}

#[cfg(test)]
mod tests {
    use super::registered;

    #[test]
    fn equivalence_group_is_one_block_before_the_app() {
        let names: Vec<&str> = registered().iter().map(|c| c.krate).collect();
        let first = names
            .iter()
            .position(|n| *n == "fc-equiv")
            .expect("fc-equiv registered");
        assert_eq!(
            names[first..],
            [
                "fc-equiv",
                "fc-rtl",
                "craft-word-model",
                "craft-model",
                "fc-netlist",
                "craft-cmd-base",
                "sc-cmd-pass",
                "sc-cmd-io",
                "sc-cmd-synth",
                "sc-cmd-view",
                "sc-app"
            ]
        );
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
    }
}
