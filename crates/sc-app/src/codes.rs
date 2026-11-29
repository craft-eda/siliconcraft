//! The diagnostic codes of this crate, and the list of all code tables.

use sc_api::command::CrateCodes;
use sc_api::diag::{Code, CodeInfo};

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
/// A command stamped `sc-app` is not one of the commands `sc-app` may register.
pub(crate) const COMMAND_OWNER: Code = Code::error("APP0055");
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

/// A knob name is unknown.
pub(crate) const KNOB_UNKNOWN: Code = Code::error("APP0201");
/// A `--set` argument has no `=`.
pub(crate) const SET_FORM: Code = Code::error("APP0202");
/// A knob value cannot be parsed.
pub(crate) const KNOB_VALUE: Code = Code::error("APP0203");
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
/// An interactive command (`sc watch`, `sc run` without a flow, `sc run -i`) needs a terminal.
pub const NO_TERMINAL: Code = Code::error("APP0405");
/// A line typed in `sc run` cannot be run.
pub const SHELL_LINE: Code = Code::error("APP0406");
/// `undo` in `sc run` with no line to take back.
pub const SHELL_NOTHING_TO_UNDO: Code = Code::error("APP0407");
/// `redo` in `sc run` with no line that `undo` took back.
pub const SHELL_NOTHING_TO_REDO: Code = Code::error("APP0408");
/// `save` in `sc run` would overwrite a file.
pub const SHELL_SAVE_EXISTS: Code = Code::error("APP0409");
/// `unset` in `sc run` names a knob that is not set there.
pub const SHELL_KNOB_NOT_SET: Code = Code::error("APP0410");
/// `save` in `sc run` with no line that ran.
pub const SHELL_NOTHING_TO_SAVE: Code = Code::error("APP0411");
// `APP0412` (the interactive session held the most lines it kept) and `APP0413` (an option
// of `sc` did not apply to the interactive session) are retired and never reused: the
// session writes a run directory, so it keeps every line and takes every option.
/// `sc help` or `help` in `sc run` names no command, knob or built-in.
pub const HELP_TOPIC_UNKNOWN: Code = Code::error("APP0414");
/// The trace filter (`--trace` or `SC_LOG`) is not valid.
pub const BAD_TRACE_FILTER: Code = Code::error("APP0415");
/// A trace filter was given, but a `tracing` subscriber is installed already.
pub const TRACE_ALREADY_SET: Code = Code::error("APP0416");
/// `--trace` was given to a run that writes no run directory.
pub const TRACE_NO_RUN_DIR: Code = Code::error("APP0417");
/// The terminal of an interactive `sc run` does not support scroll regions.
pub const NO_SCROLL_REGIONS: Code = Code::error("APP0418");
/// `sc run FLOW` was given a flow file with no step.
pub const FLOW_EMPTY: Code = Code::error("APP0419");
/// `save` in an interactive `sc run` under `--hermetic`: the mode is not in the file.
pub const SAVE_HERMETIC: Code = Code::note("APP0420");
/// The session of `sc run` panicked outside a command.
pub const SESSION_PANICKED: Code = Code::error("APP0421");
/// `phases.json` of a run could not be written.
pub const PHASES_NOT_WRITTEN: Code = Code::warning("APP0422");
/// The stream of the session does not see its steps, so loop rows are missing.
pub const STREAM_UNSEEN: Code = Code::warning("APP0423");
/// The run directory of `sc serve` cannot be trusted.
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
/// The server cannot start a thread or catch signals.
pub const SERVE_START: Code = Code::error("APP1410");
/// The served checkpoint cannot be timed: no constraints, or constraints with no clock.
pub const SERVED_TIMING_NO_CLOCK: Code = Code::error("APP1411");
/// The timer of the served view is in use by another request.
pub const SERVED_TIMER_BUSY: Code = Code::error("APP1412");
/// A request panicked while it held the timer of the served view.
pub const SERVED_TIMER_LOST: Code = Code::error("APP1414");
/// A design query was asked for something outside what it accepts.
pub const INSPECT_INVALID: Code = Code::error("APP1415");
/// A design query was asked for an object that does not exist.
pub const INSPECT_NOT_FOUND: Code = Code::error("APP1416");
/// A design query would do more work than its budget.
pub const INSPECT_BUDGET: Code = Code::error("APP1417");
/// A reference by name matches two objects.
pub const INSPECT_AMBIGUOUS: Code = Code::error("APP1418");
/// The name index of the design cannot be built.
pub const INSPECT_INDEX: Code = Code::error("APP1419");
/// A `--set` knob of `sc serve` that no servable command and not the timer reads.
pub const SERVE_KNOB_UNREAD: Code = Code::note("APP1420");
/// A served request of a command asks for a file to be written.
pub const SERVED_NO_FILE: Code = Code::error("APP1421");
/// A query asks for the markers of a rule check that the served view has not run.
pub const SERVED_DRC_NOT_RUN: Code = Code::error("APP1422");
/// A query about the hierarchy of a design that has no recorded hierarchy.
pub const HIER_NONE: Code = Code::error("APP1423");
/// The recorded hierarchy of a design is not a tree.
pub const HIER_MALFORMED: Code = Code::error("APP1424");
/// A timing command names a scenario the design does not have.
pub const UNKNOWN_SCENARIO: Code = Code::error("APP1425");
/// A step times one scenario or corner of a design that has more.
pub const STEP_ONE_SCENARIO: Code = Code::note("APP1426");
/// A step times one corner of a design that has more.
pub const STEP_ONE_CORNER: Code = Code::note("APP1427");
/// A command that stores RC networks finds no RC corner to store them for.
pub const NO_RC_CORNER: Code = Code::error("APP1428");
/// A net of a SPEF file is not in the design.
pub const SPEF_NET_UNKNOWN: Code = Code::warning("APP1429");
/// A pin or port of a SPEF net does not fit the design.
pub const SPEF_NODE_UNKNOWN: Code = Code::warning("APP1430");
/// A value of a SPEF net is not one the database can store.
pub const SPEF_VALUE: Code = Code::warning("APP1431");
/// Coupling capacitors of a SPEF file are added to the capacitance to ground.
pub const SPEF_COUPLING_FOLDED: Code = Code::note("APP1432");
/// The rules file and the library have different numbers of routing layers.
pub const EXTRACT_LAYER_COUNT: Code = Code::error("APP1434");
/// The network of a SPEF net breaks a rule of the database.
pub const SPEF_NET_REFUSED: Code = Code::warning("APP1435");
/// Nets of the RC corner keep the network stored before `io.read_spef`.
pub const SPEF_KEPT: Code = Code::note("APP1436");
/// `io.write_spef` writes the estimate for a net whose stored network the timer cannot use.
pub const SPEF_WRITE_UNUSABLE: Code = Code::note("APP1437");
/// A second net of a SPEF file reaches a net of the design that an earlier net of the file has.
pub const SPEF_NET_TWICE: Code = Code::warning("APP1438");
/// `power.report` names a scenario the design does not have.
pub const UNKNOWN_POWER_SCENARIO: Code = Code::error("APP1441");
/// `power.report` cannot write the file of `nets_out`.
/// `io.write_sdc` names a mode the design does not have.
pub const SDC_WRITE_MODE_UNKNOWN: Code = Code::error("APP1442");
/// `io.write_sdc` on a design with several modes, without a mode.
pub const SDC_WRITE_MODE_UNNAMED: Code = Code::error("APP1443");
pub const POWER_NETS_OUT: Code = Code::error("APP1440");
/// `io.read_def` found supply pins of cells that no `SPECIALNETS` connection of the file names.
pub const DEF_SUPPLY_PINS_UNCONNECTED: Code = Code::note("APP1444");
/// `io.write_sdf` is not told which mode to write and the scenarios of the design are in more
/// than one.
pub const SDF_WRITE_MODES: Code = Code::error("APP1445");
/// `design.block` names a definition that no module of the Word IR or of the design comes from.
pub const BLOCK_UNKNOWN: Code = Code::error("APP1446");
/// `synth.datapath` could not map or time a candidate adder alone.
pub const ADDER_TRUTH_FAILED: Code = Code::error("APP1450");
/// `synth.lower` could not map the logic that the scan structures cover.
pub const SCAN_AREA_FAILED: Code = Code::note("APP1451");
/// `synthesize` got a `from` stage that comes after its `to` stage.
pub const SYNTHESIZE_RANGE: Code = Code::error("APP1460");
/// `synthesize` got a `from` and `to` window that holds no stage of the pipeline it runs.
pub const SYNTHESIZE_EMPTY: Code = Code::error("APP1461");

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
/// A command failed and gave no error diagnostic.
pub(crate) const SILENT_FAILURE: Code = Code::error("APP0801");
/// A query of the library set ran on a design with no library.
pub(crate) const NO_LIBRARY: Code = Code::error("APP0802");

/// The library has no tie cell for a constant that the design uses.
pub(crate) const TIE_NO_CELL: Code = Code::error("APP0901");
/// The tie cell named by the `cell` parameter does not give a needed constant.
pub(crate) const TIE_CELL_CHOICE: Code = Code::error("APP0902");
/// A constant net has a driver.
pub(crate) const TIE_CONSTANT_DRIVEN: Code = Code::error("APP0903");
/// Tie cells were added to a placed design and are unplaced.
pub(crate) const TIE_UNPLACED: Code = Code::note("APP0904");
/// The tie cell named by the `cell` parameter is flagged `dont_use` in Liberty and used.
pub(crate) const TIE_CELL_FLAGGED: Code = Code::note("APP0905");
/// The tie cell named by the `cell` parameter is excluded by `synth.dont_use`.
pub(crate) const TIE_CELL_EXCLUDED: Code = Code::error("APP0906");
/// `place.split_ties` left a tie net as it is.
pub(crate) const TIE_SPLIT_SKIPPED: Code = Code::note("APP0907");

/// `equiv.clock` has no value.
pub(crate) const EQUIV_CLOCK_MISSING: Code = Code::error("APP1001");
/// `equiv.clock` is neither `["none"]` nor a port and an edge.
pub(crate) const EQUIV_CLOCK_BAD: Code = Code::error("APP1002");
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
/// `equiv.sweep_log` has more than one folder.
pub(crate) const EQUIV_SWEEP_LOG_MANY: Code = Code::error("APP1009");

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
        explanation: "A command has an empty `description`, or one that is only white space. The help (`sc help <command>`) and the reference page are made from it. Set it with `with_description`. Severity: error.",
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
        explanation: "A knob has an empty `doc`. The help (`sc help knob <name>`) and the knob reference are made from it. Give the knob a doc line. Severity: error.",
    },
    CodeInfo {
        code: HELP_NO_SUMMARY,
        summary: "command has no summary",
        explanation: "A command has an empty `summary`, or one that is only white space. The summary is the one line of `sc help`, of the command lists and of the page description. Set it in `CommandMeta::new`. Severity: error.",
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
        explanation: "The `command` of a step or of a command hook is not registered. Check the spelling, or list the commands with `sc help`. Severity: error.",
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
        explanation: "A step has a `pipeline` key, and its command does not run passes that a flow can name. Remove the key, or use a command that lists a default pipeline in `sc help <command>`. The message names the step and the command. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_ANCHOR,
        summary: "the anchor of a pipeline is not the IR of its command",
        explanation: "The anchor of the pipeline (`word`, `bit`, `netlist` or `placed`) names another IR than the one the command works on. The message names both. Use the anchor the command gives in its default pipeline. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_PASS_UNKNOWN,
        summary: "a pipeline names an unknown pass",
        explanation: "The name in the pipeline is no pass of any command. `sc help pass` lists the passes. The message names the pass and the column. Severity: error.",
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
        explanation: "The pass has no option of that name. `sc help pass <name>` lists its options with the knob each one sets. The message names the pass, the option and the options it has. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_NOT_HOSTED,
        summary: "a pipeline names a pass the command does not run",
        explanation: "The pass exists, but the command of the step does not run it, so it cannot be named in the pipeline of that step. The message names the command and the passes it runs. Severity: error.",
    },
    CodeInfo {
        code: PIPELINE_TWICE,
        summary: "a pipeline names a pass twice",
        explanation: "Each pass runs at most once in a pipeline, because its metrics carry its name. The message names the pass. Severity: error.",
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
        code: KNOB_UNKNOWN,
        summary: "unknown knob",
        explanation: "A flow `[knobs]` table, a step `knobs` table or a `--set` argument names a knob that is not registered. The message names the knob. Check the spelling, or see the knobs reference page. Severity: error.",
    },
    CodeInfo {
        code: SET_FORM,
        summary: "`--set` argument is malformed",
        explanation: "A `--set` argument must have the form `name=value`. It has no `=`, or the name before the `=` is empty. Fix the argument. Severity: error.",
    },
    CodeInfo {
        code: KNOB_VALUE,
        summary: "knob value cannot be parsed",
        explanation: "The value of a knob is a TOML date or time, an array with an entry that is not a string, a non-finite float (nan, inf), or a table with values that are not strings. Knob values are booleans, integers, finite floats, strings, a table of strings for a map knob, or an array of strings for a list knob. The message names the knob. Severity: error.",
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
        explanation: "A `db.migrate` step or hook has no `out` param, so it replaces its input checkpoint. The hash of every step that reads that file covers its content before the run, so a replaced file would make a later resume refuse, and the flow could not tell that the step made the file. In-place migration is allowed only as the single command of a run, for example `sc db migrate --path <file>`. In a flow, set `out` to a new path. Severity: error.",
    },
    CodeInfo {
        code: CODE_UNKNOWN,
        summary: "diagnostic code is unknown",
        explanation: "A key of `diag.policy`, or the code given to `sc explain`, is not a registered diagnostic code. This is usually a typo. The codes reference page lists every code. Severity: error.",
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
        explanation: "`sc watch`, `sc run` without a flow and `sc run -i` draw on the terminal and read keys, so standard input and standard output must both be a terminal. The command was started with one of them redirected, for example in a pipe or a CI job. Run it in an interactive terminal. Instead of `sc watch`, read `events.jsonl` of the run directory; instead of an interactive `sc run`, run the commands with `sc <command>` or a flow file with `sc run FLOW`, which prints plain lines without a terminal. Severity: error.",
    },
    CodeInfo {
        code: SHELL_LINE,
        summary: "a line of sc run cannot be run",
        explanation: "The line typed in an interactive `sc run` is not a built-in or a registry command with valid options: a name is unknown (a command, or the topic of `help`), a quote is not closed, an option is unknown, missing or has a value of the wrong type, or the line uses an option of `sc` that belongs to the whole run (`--set`, `--hermetic`, `--run-dir`, `--sarif`, `--trace`); give those to `sc run` itself, or use `set NAME=VALUE` for a knob. The message says which, and `help <command>` shows the options. The session is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SHELL_NOTHING_TO_UNDO,
        summary: "sc run has no line to undo",
        explanation: "`undo` in an interactive `sc run` takes back the last step of the session, and no step is left. Lines that failed are not kept in the flow of the session, so they cannot be undone. Severity: error.",
    },
    CodeInfo {
        code: SHELL_NOTHING_TO_REDO,
        summary: "sc run has no line to redo",
        explanation: "`redo` in an interactive `sc run` puts back the step that `undo` took back last. Nothing was undone, or a new line ran after the `undo` and cleared what could be redone. Severity: error.",
    },
    CodeInfo {
        code: SHELL_SAVE_EXISTS,
        summary: "sc run save would overwrite a file",
        explanation: "`save <file>` in an interactive `sc run` writes the steps of the session as a flow file and does not replace a file that exists. Give another name or remove the file. Severity: error.",
    },
    CodeInfo {
        code: SHELL_KNOB_NOT_SET,
        summary: "sc run unset names a knob that is not set",
        explanation: "`unset <name>` in an interactive `sc run` drops a knob that `set` gave in this session. The knob was not set, or was unset before. `knobs` marks the knobs that are set. Severity: error.",
    },
    CodeInfo {
        code: SHELL_NOTHING_TO_SAVE,
        summary: "sc run save has no line to write",
        explanation: "`save <file>` in an interactive `sc run` writes the steps of the session as a flow file, and the session has no step (none has run, or all were undone). A flow file with no step is not written. Severity: error.",
    },
    CodeInfo {
        code: HELP_TOPIC_UNKNOWN,
        summary: "unknown help topic",
        explanation: "`sc help` or `help` in an interactive `sc run` was given words that name no command, no group of commands, no built-in and no knob. A command is written `place.legalize` or `place legalize`, and a knob as `knob run.seed`; a knob has no topic of its own without the word `knob`. `sc help` lists the commands and `sc help knob` the knobs. Severity: error.",
    },
    CodeInfo {
        code: BAD_TRACE_FILTER,
        summary: "trace filter is not valid",
        explanation: "The filter of `--trace`, or the value of `SC_LOG` when `--trace` is not given, is not a valid filter expression. A filter is a list of directives separated by commas, such as `synth.logic_opt=debug,info`; a directive is a level (`error`, `warn`, `info`, `debug`, `trace`, `off`) or a target and a level. Severity: error.",
    },
    CodeInfo {
        code: TRACE_ALREADY_SET,
        summary: "trace output cannot start, a subscriber exists",
        explanation: "A trace filter was given (`--trace`, or `SC_LOG`) and `trace.log` should be written, but this process has a `tracing` subscriber already, so a second one cannot be installed. Start the run without the other subscriber, or without a trace filter. Severity: error.",
    },
    CodeInfo {
        code: TRACE_NO_RUN_DIR,
        summary: "--trace without a run directory",
        explanation: "`--trace FILTER` was given, and the trace is written to `trace.log` of the run directory, but this run writes none: `sc <command>` writes a run directory only with `--run-dir`. Give `--run-dir`, or leave out `--trace`. `SC_LOG` alone is read only by a run that has a run directory, so it never raises this. Severity: error.",
    },
    CodeInfo {
        code: NO_SCROLL_REGIONS,
        summary: "the terminal does not support scroll regions",
        explanation: "An interactive `sc run` keeps its input and live area at the bottom of the screen and writes finished lines into the scrollback above it with a scroll region, and the terminal did not honour one (the check sets a region and asks for the cursor position). Use a terminal or multiplexer that supports scroll regions, or run a flow file with `sc run FLOW`, which prints plain lines on such a terminal. Severity: error.",
    },
    CodeInfo {
        code: FLOW_EMPTY,
        summary: "the flow file has no step",
        explanation: "`sc run FLOW` runs the steps of a flow file, and the file has no `[[step]]` table, so there is nothing to run. Nothing is written, not even a run directory. Add a step, or run `sc run` without a flow for an interactive session. Severity: error.",
    },
    CodeInfo {
        code: SAVE_HERMETIC,
        summary: "save under --hermetic does not record the mode",
        explanation: "`save FILE` in an interactive `sc run` started with `--hermetic` wrote the flow, and a flow file has no place for hermetic mode, so a replay of the file checks the determinism opt-outs, Python hooks and the build id only if it is run with `--hermetic` again. The knobs of `--set` are in the file. Severity: note.",
    },
    CodeInfo {
        code: SESSION_PANICKED,
        summary: "the session of sc run panicked",
        explanation: "The thread that runs the session of `sc run` panicked outside a command: while it opened the run directory, wrote to a sink or rewrote `config.lock`. A command that panics is `KRN0004` instead and the session goes on. The message holds the text of the panic; the run ends with exit code 101 and the files of the run directory may be incomplete. This is a bug: report it with the message. Severity: error.",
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
        code: SERVE_RUN_DIR,
        summary: "the run directory of the server cannot be trusted",
        explanation: "`sc serve --run DIR` and the client that reads `DIR/session.json` accept only a directory that is not a symbolic link, is owned by the user and is not writable by anyone else, and whose identity does not change while the server runs. The message says which check failed. Create the directory with mode 0700 as the user who runs the server. Severity: error.",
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
        explanation: "`sc serve --live` accepted a command and the pyramid of the new state could not be built, stored or published (a build error, a full disk, or a panic of the builder thread). The server goes on with the view it had; `GET /v1/status` shows the code, the message and the epoch of the view that stayed in `build_error` until a later rebuild succeeds. The message names the cause. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_INVALID,
        summary: "a design query is asked for something it does not accept",
        explanation: "A design query (`design.find` or `design.object`) got a page size of zero or above the limit, a cursor past the last row or one that is not a reference, a cursor or `count` with a fuzzy search, a fuzzy search without a name, an empty or too long name pattern, a name pattern whose automaton would be too large or is not valid, a box with a corner out of order, a reference that is not `kind:name`, an object given in more than one way, or a part (`connections`, `pins`, `children`, `shapes`) that does not apply to the kind of the object. The message names the parameter. Ask for something inside the limit; a request above a limit is refused, never clamped. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_BUDGET,
        summary: "a design query would do more work than its budget",
        explanation: "`design.find` walks the name index of the design, and every key and every transition of the pattern automaton it visits is counted. The walk stopped because it would visit more than `work`, or than the bound of the server. Ask for fewer kinds, a pattern with a longer literal start (`lsu*` walks only the names under it), a later cursor, or raise `work` up to the bound. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_AMBIGUOUS,
        summary: "a name matches two objects",
        explanation: "The whole name of a lookup (`design.object` by reference, or `design.find` with a name that has no wildcard) belongs to two objects of the same kind: a name stored whole in the top module (a flat design stores `a/b/c` as one name) equals the path of instance names and the local name of another object. Ask for the object by `kind` and `id`, which `design.find` gives for each; a pattern lists both. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_INDEX,
        summary: "the name index of the design cannot be built",
        explanation: "The name index that `design.find` and `design.object` read could not be built from the design: it has more names than the index takes (134 million), an instance tree that reaches a module by more than a million paths, or a chunk of rows with more than 4 GiB of name bytes, or the index builder failed. The message names the cause. The request is fine; the design is not for this index. Severity: error.",
    },
    CodeInfo {
        code: INSPECT_NOT_FOUND,
        summary: "a design query is asked for an object that does not exist",
        explanation: "The row of a module, instance, net, pin or port that a design query was asked for is not live: it is past the last row, deleted, or in a module that is deleted. Search for the object again. Severity: error.",
    },
    CodeInfo {
        code: HIER_NONE,
        summary: "the design has no recorded hierarchy",
        explanation: "A query about the hierarchy (`design.object` or `design.find` on `hier_node`, `view.colour` or `view.select` with a change, `timing.slack` with `scope`) was made on a design that `design.flatten` has not flattened, so there is no instance tree to read. The call had no effect. Run `design.flatten` first. Severity: error.",
    },
    CodeInfo {
        code: HIER_MALFORMED,
        summary: "the recorded hierarchy is not a tree",
        explanation: "The instance tree that `design.flatten` recorded has a node whose parent is not above it or a top that has a parent, so the hierarchy index cannot be built. The design is damaged, not the request. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_SCENARIO,
        summary: "a timing command names a scenario the design does not have",
        explanation: "The `scenario` parameter of a timing command names a scenario that the timer does not time. The message names it and lists the scenarios of the design (`timing.scenarios`). Give one of them, or leave `scenario` out for the worst over the scenarios. Severity: error.",
    },
    CodeInfo {
        code: STEP_ONE_SCENARIO,
        summary: "a step uses one scenario of a design that has more",
        explanation: "The design has more than one scenario, and the step works on the first one only: it reads its timing from the first scenario (its corner and its mode). The message names the step and the scenario. The result is right for that scenario and is not checked against the others. Run `timing.slack` or `timing.summary` for the others. Severity: note.",
    },
    CodeInfo {
        code: NO_RC_CORNER,
        summary: "no RC corner to store networks for",
        explanation: "`route.extract` or `io.read_spef` was given no `rc_corner` and the design has no corner, whose RC corner is the default. Load the libraries with `lib.load` or name the RC corner. Severity: error.",
    },
    CodeInfo {
        code: SPEF_NET_UNKNOWN,
        summary: "SPEF net is not in the design",
        explanation: "A net of the SPEF file has no net of the design with its name and bit, and the ports of its `*CONN` do not all lie on one net of the design, so `io.read_spef` leaves it out. The message gives the number of such nets and the first. A file of another netlist, or of supply nets the design does not hold, gives this. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_NODE_UNKNOWN,
        summary: "SPEF pin or port does not fit the design",
        explanation: "A net of the SPEF file names an instance pin or a port that the design does not have, or that is on another net of the design, so `io.read_spef` leaves the net out. The message gives the number of such nets and the first, with the pin or port. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_VALUE,
        summary: "SPEF value the database cannot store",
        explanation: "A capacitance or resistance of a net of the SPEF file is not a finite number of at least 0, so `io.read_spef` leaves the net out. The message gives the number of such nets and the first, with the value. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_COUPLING_FOLDED,
        summary: "SPEF coupling added to the capacitance to ground",
        explanation: "The database stores no coupling capacitors, so `io.read_spef` adds each coupling capacitor of a net to the capacitance to ground of its node on that net. The message gives the number of capacitors. Severity: note.",
    },
    CodeInfo {
        code: EXTRACT_LAYER_COUNT,
        summary: "rules and library have different numbers of routing layers",
        explanation: "`route.extract` numbers the routing layers of the library from the bottom (metal 1) and looks up the tables of the rules file by that number. The `LayerCount` of the rules file is not the number of routing layers of the library, so a wire would get the tables of another metal. The message gives both numbers and the routing layers of the library. Use the rules file of the technology of the library. Severity: error.",
    },
    CodeInfo {
        code: SPEF_NET_REFUSED,
        summary: "SPEF net with a network the database refuses",
        explanation: "The network of a net of the SPEF file breaks a rule of the database that the file can break: it has no node (an empty `*D_NET`), a resistor joins a node to itself, or it has more nodes than the database indexes. `io.read_spef` leaves the net out and stores the others. The message gives the number of such nets, and the first with its reason. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_KEPT,
        summary: "nets of the RC corner keep their stored network",
        explanation: "`io.read_spef` replaces the network of each net it stores and leaves the other nets of the RC corner as they were, so the nets that the file does not cover (a net left out with a warning, or a net the file does not list) keep the network of `route.extract` or of an earlier read, and the timer uses it. The message gives the number of such nets. Severity: note.",
    },
    CodeInfo {
        code: UNKNOWN_POWER_SCENARIO,
        summary: "power.report names a scenario the design does not have",
        explanation: "The `scenario` parameter of `power.report` names a scenario that the timer does not time. The message names it and lists the scenarios of the design (`timing.scenarios`). Give one of them, or leave `scenario` out to report every scenario. Severity: error.",
    },
    CodeInfo {
        code: SDC_WRITE_MODE_UNKNOWN,
        summary: "io.write_sdc names a mode the design does not have",
        explanation: "The `mode` parameter of `io.write_sdc` names a mode that no constraint file of the design is in. The message lists the modes of the design. Give one of them. Severity: error.",
    },
    CodeInfo {
        code: SDC_WRITE_MODE_UNNAMED,
        summary: "io.write_sdc needs a mode",
        explanation: "The design has constraint files in more than one mode, and an SDC file holds the constraints of one. The message lists the modes. Name one with the `mode` parameter. Severity: error.",
    },
    CodeInfo {
        code: POWER_NETS_OUT,
        summary: "power.report cannot write its net activity file",
        explanation: "The file that `nets_out` of `power.report` names cannot be created or written. The message gives the path and the reason of the system. Severity: error.",
    },
    CodeInfo {
        code: SPEF_NET_TWICE,
        summary: "two SPEF nets reach one net of the design",
        explanation: "A net of the SPEF file is found in the design by its name, or by the ports of its `*CONN` when the design names that net after its port. A second net of the file reached the same net of the design, so `io.read_spef` keeps the first and leaves the second out. The message gives the number of such nets, and the first with the two names. Severity: warning.",
    },
    CodeInfo {
        code: SDF_WRITE_MODES,
        summary: "io.write_sdf needs a mode",
        explanation: "The scenarios of the design are in more than one mode and `io.write_sdf` was not given a `mode`. One SDF file holds the delays and checks of one mode (the timer times one mode at a time), in the corners that `min_corner`, `typ_corner` and `max_corner` name. The message lists the modes of the scenarios. Name one with `mode` and write one file for each. Severity: error.",
    },
    CodeInfo {
        code: ADDER_TRUTH_FAILED,
        summary: "a candidate adder could not be mapped and timed alone",
        explanation: "`synth.datapath` ranks each candidate adder by mapping it alone with the area map of the flow and timing it with the netlist timer. The map, the constraints or the timer failed for one candidate; the message names the candidate, the part that failed and its reason. The step stops with this diagnostic and the design is as it was. Report it with the design and the step knobs. Severity: error.",
    },
    CodeInfo {
        code: SCAN_AREA_FAILED,
        summary: "the area of the scan structures could not be measured",
        explanation: "With `synth.word.scan_area` on, `synth.lower` maps the logic that the chains and prefix patterns of the Word IR cover, alone and with the area map of the flow, to report its area. The scratch circuit or the map failed; the message gives the reason. The areas are left out of the output and the lowering is not affected. Severity: note.",
    },
    CodeInfo {
        code: SYNTHESIZE_RANGE,
        summary: "the `from` stage of `synthesize` comes after its `to` stage",
        explanation: "`synthesize` runs the stages of its pipeline from the stage `from` to the stage `to`, in the order of the pipeline. The `from` stage of the step comes after its `to` stage, so no stage would run. The message names both. Give `from` a stage that is not after `to`, or leave one of them out. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYNTHESIZE_EMPTY,
        summary: "the window of `synthesize` holds no stage",
        explanation: "`synthesize` runs the stages from `from` to `to` that the choice of `buffering` includes. The window holds none of them, for example `from` and `to` both name a stage that `buffering` leaves out, so nothing would run and the step would end without a result. The message names the window and `buffering`. Widen the window or change `buffering`. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_UNKNOWN,
        summary: "design.block names no definition",
        explanation: "`design.block` was given a name that no module of the Word IR and no module of the design comes from. A module comes from a definition when it is named like it, or `<definition>__<k>` for another parameter set in the Word IR, or when `design.uniquify` made it as a copy of it. The message names the module. Check the spelling: the name is the RTL name of the module, as `read` and `elaborate` have it. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SPEF_WRITE_UNUSABLE,
        summary: "SPEF written from the estimate for an unusable stored network",
        explanation: "`io.write_spef` writes what the timer uses. The timer ignores a stored network that it cannot use (`TIM0423`: a loop, a network that does not reach every node, a pin or port without a node) and times the net with the estimate, so the file has the estimate for that net. The message gives the number of such nets. Severity: note.",
    },
    CodeInfo {
        code: STEP_ONE_CORNER,
        summary: "a step uses one corner of a design that has more",
        explanation: "The design has more than one corner, and the step works on the first one only: it reads its timing from the first corner. The message names the step and the corner. The result is right for that corner and is not checked against the others. Run `timing.slack` or `timing.summary` for the others. Severity: note.",
    },
    CodeInfo {
        code: DEF_SUPPLY_PINS_UNCONNECTED,
        summary: "supply pins of cells that the DEF file leaves unconnected",
        explanation: "The special nets of the DEF file connect the supply pins of the cells by name with `( * pin )`. Some power or ground pins of the placed cells have a name that no such connection gives, for example the bulk pins of a cell. They stay unconnected: the rule checker treats all of them as one floating power or ground group. One note per read, with the count of pins and the pin names. Connect them in the file, or ignore the note when the cell pins are meant to float. Severity: note.",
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
        code: SERVED_TIMER_BUSY,
        summary: "the timer of the served view is in use",
        explanation: "A command that reads the timer of a served view found the timer taken by another request. The timer is shared by the requests of the view and used by one at a time; the server answers `429`. Ask again. Severity: error.",
    },
    CodeInfo {
        code: SERVED_TIMING_NO_CLOCK,
        summary: "the served design cannot be timed: no clock",
        explanation: "The timing routes of `sc serve` build one timer per content id. The checkpoint has no timing constraints, or its constraints define no clock, so no endpoint has a capture clock and there is nothing to report. The state of the timer is `unavailable` with this code and the message says which of the two it is. Read an SDC file that defines a clock (`io.read_sdc`) before the checkpoint is written. Severity: error.",
    },
    CodeInfo {
        code: SERVE_START,
        summary: "the server cannot start a thread or catch signals",
        explanation: "`sc serve` could not start one of its threads (the session worker, the pyramid builder or the signal watcher) or register the handlers for SIGINT and SIGTERM, so it stops before it serves. The message holds the operating system error. Severity: error.",
    },
    CodeInfo {
        code: SERVE_KNOB_UNREAD,
        summary: "a --set knob of sc serve is read by nothing the view runs",
        explanation: "`sc serve --set` gives one set of knob values to the timer of the view and to every command of the view that the server may run. The knob exists, but no servable command lists it (or its namespace) in its knobs and the timer does not read it, so it changes nothing that the view answers. The message names the knob. With `--live` the knob still reaches the commands of the session. Severity: note.",
    },
    CodeInfo {
        code: SERVE_PYRAMID,
        summary: "the tile pyramid of the checkpoint cannot be built or stored",
        explanation: "`sc serve` builds the pyramid of the checkpoint into `DIR/tiles/` when no sidecar of the same checkpoint and builder version exists, and the build, the write or the rename failed. The message names the file and the error. Severity: error.",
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
        code: SILENT_FAILURE,
        summary: "command failed without a diagnostic",
        explanation: "A command failed, but it returned no error diagnostic. This is an internal error: a command must explain every failure. The message names the command's work. Report it with the inputs. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "no library is loaded",
        explanation: "A command that reads the compiled libraries of the design ran when the design has none. Run `lib.load` first. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: TIE_NO_CELL,
        summary: "the library has no tie cell for a constant",
        explanation: "`synth.insert_ties` found a constant net with a load, and no usable cell of the loaded libraries has an output that is that constant and no signal input. The cell is chosen by function, not by name or LEF class: it needs a Liberty output function that is constant, so a cell with a tie class in LEF and no such function is not found. A cell marked `dont_use` is skipped. Load a library that has a tie cell for the constant; the message names the constant, and says so when no library is loaded. Severity: error.",
    },
    CodeInfo {
        code: TIE_CELL_CHOICE,
        summary: "the tie.cell choice does not give the constant",
        explanation: "The `tie.cell` knob of `synth.insert_ties` names a cell that is not in the loaded libraries, or has a signal input, or has no output that is the constant the design needs, or it gives one constant to more than one cell. One cell serves both constants only if it has an output for each. Change the knob or clear it to choose by function. The message names the cell and the constant. Severity: error.",
    },
    CodeInfo {
        code: TIE_CONSTANT_DRIVEN,
        summary: "a constant net has a driver",
        explanation: "`synth.insert_ties` found a constant net that an instance output or an input port of its module also drives. A tie cell would add a second driver, so nothing is changed. Remove the driver or clear the constant mark. The message names the net and the driver. Severity: error.",
    },
    CodeInfo {
        code: TIE_UNPLACED,
        summary: "tie cells are unplaced in a placed design",
        explanation: "`synth.insert_ties` added tie cells to a design that has placed instances. The new cells have no position, so the placement is no longer complete and the `placed` fact no longer holds. Place or legalise the design again. The message gives the number of cells. Severity: note.",
    },
    CodeInfo {
        code: TIE_CELL_FLAGGED,
        summary: "the tie.cell choice has the Liberty dont_use flag",
        explanation: "The `tie.cell` knob of `synth.insert_ties` names a cell whose Liberty `dont_use` flag is set. An explicit choice wins over the flag, so the cell is used as named. The flag still keeps the cell out of the choice by function. The message names the cell. Severity: note.",
    },
    CodeInfo {
        code: TIE_CELL_EXCLUDED,
        summary: "the tie.cell choice is excluded by synth.dont_use",
        explanation: "The `tie.cell` knob of `synth.insert_ties` names a cell that a pattern of the knob `synth.dont_use` matches. Both knobs are the user's own choice and they contradict each other, so neither wins. Remove the cell from one of them. The message names the cell. Severity: error.",
    },
    CodeInfo {
        code: TIE_SPLIT_SKIPPED,
        summary: "a tie net was not split",
        explanation: "`place.split_ties` found a tie net it must not change: another output or a bidirectional pin drives it, an input or bidirectional port is on it, a pin on it is of an instance of a module (its direction is not known), or the tie cell is fixed. Splitting would move a load away from a second driver or change a cell the user fixed, so the net is left as it is. The message names the net and the reason. Severity: note.",
    },
    CodeInfo {
        code: EQUIV_CLOCK_MISSING,
        summary: "equiv.clock has no value",
        explanation: "An equivalence command needs the clock of the run and `equiv.clock` has no default. Give `[\"none\"]` for a design without a register, or the clock port of the top module and its edge, for example `[\"clk_i\", \"posedge\"]`. Severity: error.",
    },
    CodeInfo {
        code: EQUIV_CLOCK_BAD,
        summary: "equiv.clock is not none or a port and an edge",
        explanation: "The knob `equiv.clock` is a list of one entry, `none`, or of two: a port name and `posedge` or `negedge`. The message names what is wrong. Severity: error.",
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
        code: EQUIV_SWEEP_LOG_MANY,
        summary: "equiv.sweep_log names more than one folder",
        explanation: "The knob `equiv.sweep_log` is a list of at most one entry, the folder of the log of the sweep calls. The list has more entries, and the run would use only the first, so it is refused. Give one folder, or an empty list for no log. Severity: error.",
    },
    CodeInfo {
        code: EQUIV_NETLIST_NO_BUNDLE,
        summary: "the design holds no RTL request for the netlist check",
        explanation: "`equiv.netlist` maps the RTL from the exact request that `elaborate` sent to the slang worker, kept in the design, and the design has none: it was not elaborated in this flow (for example a netlist read with `io.read_verilog`) or by an earlier build. Run `read` and `elaborate` in the flow before the check. Severity: error.",
    },
    CodeInfo {
        code: PARAM_LABEL,
        summary: "command parameter is named `label`",
        explanation: "A command declares a parameter `label`. Flow scripts add `label` to every command of the call table: it sets the last part of the step path of a call. A command parameter of that name could not be told apart from it. Rename the parameter. Severity: error.",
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
        explanation: "A flow script passed a parameter that the command does not have. The call table entry of a command lists its parameters and `label`; `sc help <command>` shows them. The position names the call in the script. Severity: error.",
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
        explanation: "A flow script read a knob with `knob` that the registry does not have. `sc help knob` lists the knobs. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_SOURCE_OUTSIDE,
        summary: "a script sources a file outside its folders",
        explanation: "A flow script may source files only under the folder of the script and the library folders named on the command line. The message names the file. Severity: error.",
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
        explanation: "The option table of a pass gives an option the name of a knob that `synth.check` reads to replay what the pass did (`equiv.*`, `hier.*`, `synth.seq_constprop`, `synth.scorr`, `synth.clock_gating.enable`). The two commands must read one value, so the knob stays a flow or step knob. The message names the pass, the option and the knob. Severity: error.",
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
        explanation: "Two passes of the default pipeline of a command have one id, so their metrics would collide. The message names the command and the id. Severity: error.",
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
        explanation: "A Tcl flow script defines (`proc`) or renames (`rename`) a procedure to the name of a command that flow scripts provide: a registry command, a function of the core (`checkpoint.save`, `checkpoint.load`, `knob`, `source`, `print`) or a Tcl command the front end implements (`puts`, `parray`, `while`, `for`, `info`, `proc`, `rename`). The procedure would never run, so it is refused. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: SCRIPT_PRINT,
        summary: "a line a flow script printed",
        explanation: "A flow script printed a line. The run log records it as this note, with the line as the message. Severity: note.",
    },
];

/// The code tables of the five `sc-equiv*` crates that raise codes, from `sc_equiv::ALL_CODES`.
fn equiv_codes() -> Vec<CrateCodes> {
    vec![
        CrateCodes {
            krate: "sc-equiv",
            about: "The equivalence run (`EQV0001` to `EQV0099`).",
            codes: &sc_equiv::ALL_CODES[0..1],
        },
        CrateCodes {
            krate: "sc-equiv-rtl",
            about: "The equivalence RTL mapping (`EQV0100` to `EQV0199`).",
            codes: &sc_equiv::ALL_CODES[1..2],
        },
        CrateCodes {
            krate: "sc-equiv-word",
            about: "The equivalence Word IR mapping (`EQV0200` to `EQV0299`).",
            codes: &sc_equiv::ALL_CODES[2..3],
        },
        CrateCodes {
            krate: "sc-equiv-model",
            about: "The equivalence model (`EQV0300` to `EQV0399`).",
            codes: &sc_equiv::ALL_CODES[3..4],
        },
        CrateCodes {
            krate: "sc-equiv-net",
            about: "The equivalence netlist mapping (`EQV0400` to `EQV0499`).",
            codes: &sc_equiv::ALL_CODES[4..5],
        },
    ]
}

/// The codes of every crate that has any, in a fixed order: the platform crates from the lowest
/// layer up, then the equivalence group (`EQV`, in the order of `sc_equiv::ALL_CODES`), then
/// `sc-app` last. A group of crates with one prefix is registered together, as a block.
#[must_use]
#[allow(clippy::too_many_lines, reason = "one table entry per crate")]
pub fn registered() -> Vec<CrateCodes> {
    let mut all = vec![
        CrateCodes {
            krate: "sc-api",
            about: "Commands, knobs and metrics (`API`).",
            codes: &[sc_api::diag::CODES],
        },
        CrateCodes {
            krate: "sc-kernel",
            about: "Kernel building blocks, backends and budgets (`KRN`).",
            codes: &[sc_kernel::CODES],
        },
        CrateCodes {
            krate: "sc-format",
            about: "File access (`IO`).",
            codes: &[sc_format::CODES],
        },
        CrateCodes {
            krate: "sc-liberty",
            about: "The Liberty reader (`LIB`).",
            codes: &[sc_liberty::CODES],
        },
        CrateCodes {
            krate: "sc-verilog",
            about: "The Verilog reader (`VLG0001` to `VLG0006`).",
            codes: &[sc_verilog::CODES],
        },
        CrateCodes {
            krate: "sc-bookshelf",
            about: "The Bookshelf reader (`BKS0001` to `BKS0007`, `BKS0110` to `BKS0112`, `BKS0118`).",
            codes: &[sc_bookshelf::CODES],
        },
        CrateCodes {
            krate: "sc-routefmt",
            about: "The route guide (`GDE`) and ISPD 2008 global routing (`IGR`) formats.",
            codes: &[sc_routefmt::CODES],
        },
        CrateCodes {
            krate: "sc-gds",
            about: "The GDS record encoding, layer map reader and cell stream scanner (`GDS0001` to `GDS0007`, `GDS0010`).",
            codes: &[sc_gds::CODES],
        },
        CrateCodes {
            krate: "sc-io",
            about: "The LEF (`LEF`) reader, the Verilog loader and writer (`VLG0101` and up) and the other file formats.",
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
            krate: "sc-wave",
            about: "The VCD and FST reader (`WAV`).",
            codes: &[sc_wave::codes::CODES],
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
            krate: "sc-db",
            about: "The database (`DB`) and the `.sclib` reader and writer (`SCL`).",
            codes: &[sc_db::CODES, sc_db::library::format::CODES],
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
            krate: "sc-word",
            about: "The Word IR (`WRD`).",
            codes: &[sc_word::CODES],
        },
        CrateCodes {
            krate: "sc-aiger",
            about: "AIGER reading and writing (`BIT`).",
            codes: &[sc_aiger::CODES],
        },
        CrateCodes {
            krate: "sc-blif",
            about: "BLIF reading (`BLF`).",
            codes: &[sc_blif::CODES],
        },
        CrateCodes {
            krate: "sc-bit",
            about: "The Bit IR and the AIGER conversions (`BIT`).",
            codes: &[sc_bit::CODES],
        },
        CrateCodes {
            krate: "sc-worker",
            about: "Worker processes (`WRK`).",
            codes: &[sc_worker::CODES],
        },
        CrateCodes {
            krate: "sc-sat",
            about: "SAT solving (`SAT`).",
            codes: &[sc_sat::CODES],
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
            krate: "sc-frontend",
            about: "The RTL frontend (`RTL`).",
            codes: &[sc_frontend::CODES],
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
    ];
    all.extend(equiv_codes());
    all.push(CrateCodes {
        krate: "sc-cmd-pass",
        about: "The generic pass commands (`PCM`).",
        codes: &[sc_cmd_pass::CODES],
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
            .position(|n| *n == "sc-equiv")
            .expect("sc-equiv registered");
        assert_eq!(
            names[first..],
            [
                "sc-equiv",
                "sc-equiv-rtl",
                "sc-equiv-word",
                "sc-equiv-model",
                "sc-equiv-net",
                "sc-cmd-pass",
                "sc-app"
            ]
        );
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
    }
}
