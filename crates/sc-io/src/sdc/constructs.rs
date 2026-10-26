//! The SDC construct table: what the reader stores, evaluates, drops and rejects.
//!
//! The context `top` holds the commands. The options of a command are in the context named
//! after it, written as in the file (`-period`). Positional arguments are in the context
//! `<command> argument`. The table lists what the constraint model and the evaluator know,
//! and the commands and options the timing spec names. It is not an inventory of a published
//! reference, so a name that is not listed is unknown (`SDC0004` for a command, `SDC0006` for
//! an option), and the reader rejects it.
//!
//! A gap that can only make results pessimistic, or leaves a check undone, is ignored with a
//! note. A command that the timing spec accepts but the reader cannot apply yet, so results can
//! be optimistic, is skipped with a warning (`Warned`, `SDC0015`) that names the issue. Any
//! other gap that can make results optimistic is an error.

use crate::coverage::{Construct, construct_table};

/// The commands the reader turns into a constraint, one per `Cmd` variant of the model
/// (`set_input_delay` and `set_output_delay` share one).
pub const PARSED: &[&str] = &[
    "create_clock",
    "create_generated_clock",
    "set_clock_latency",
    "set_clock_uncertainty",
    "set_clock_groups",
    "set_input_delay",
    "set_output_delay",
    "set_load",
    "set_driving_cell",
    "set_input_transition",
    "set_false_path",
    "set_multicycle_path",
    "set_max_delay",
    "set_units",
    "current_design",
];

/// The general-purpose commands among the evaluated ones; the rest are object queries.
pub const GENERAL: &[&str] = &[
    "set",
    "expr",
    "list",
    "current_instance",
    "set_hierarchy_separator",
];

/// The commands the evaluator runs itself: the general-purpose commands `set`, `expr`, `list`,
/// `current_instance` and `set_hierarchy_separator`, and the object queries.
pub const EVALUATED: &[&str] = &[
    "set",
    "expr",
    "list",
    "current_instance",
    "set_hierarchy_separator",
    "get_ports",
    "get_pins",
    "get_cells",
    "get_nets",
    "get_clocks",
    "all_inputs",
    "all_outputs",
    "all_registers",
];

/// The option rows whose spelling comes from the constraint model and common SDC practice, not
/// from the timing spec, the plan or the evaluator. The SDC 2.1 reference is not available
/// (#135), so these are unchecked; they are kept so that real files can be read. Each has the
/// note `UNSOURCED_NOTE` in the table, and a test keeps this list and the table equal.
/// Check every entry against the reference when it arrives (#135).
///
/// - `create_clock`: `-waveform`
/// - `set_clock_latency`: `-source`, `-rise`, `-fall`, `-min`, `-max`, `-early`, `-late`, `-clock`
/// - `set_clock_uncertainty`: `-setup`, `-hold`, `-from`, `-to`, `-rise_from`, `-fall_from`, `-rise_to`, `-fall_to`
/// - `set_clock_groups`: `-name`, `-logically_exclusive`, `-physically_exclusive`, `-asynchronous`, `-group`, `-allow_paths`
/// - `set_input_delay`: `-clock`, `-rise`, `-fall`
/// - `set_output_delay`: `-clock`, `-rise`, `-fall`
/// - `set_load`: `-min`, `-max`, `-pin_load`, `-wire_load`
/// - `set_driving_cell`: `-lib_cell`, `-library`, `-pin`, `-from_pin`, `-rise`, `-fall`, `-min`, `-max`, `-input_transition_rise`, `-input_transition_fall`
/// - `set_input_transition`: `-rise`, `-fall`, `-min`, `-max`
/// - `set_false_path`: `-setup`, `-hold`, `-rise_to`, `-fall_to`
/// - `set_multicycle_path`: `-setup`, `-hold`, `-rise_to`, `-fall_to`, `-start`, `-end`
/// - `set_max_delay`: `-rise_to`, `-fall_to`
/// - `set_units`: `-time`, `-capacitance`, `-resistance`, `-voltage`, `-current`, `-power`
pub const UNSOURCED: &[(&str, &str)] = &[
    ("create_clock", "-waveform"),
    ("set_clock_latency", "-source"),
    ("set_clock_latency", "-rise"),
    ("set_clock_latency", "-fall"),
    ("set_clock_latency", "-min"),
    ("set_clock_latency", "-max"),
    ("set_clock_latency", "-early"),
    ("set_clock_latency", "-late"),
    ("set_clock_latency", "-clock"),
    ("set_clock_uncertainty", "-setup"),
    ("set_clock_uncertainty", "-hold"),
    ("set_clock_uncertainty", "-from"),
    ("set_clock_uncertainty", "-to"),
    ("set_clock_uncertainty", "-rise_from"),
    ("set_clock_uncertainty", "-fall_from"),
    ("set_clock_uncertainty", "-rise_to"),
    ("set_clock_uncertainty", "-fall_to"),
    ("set_clock_groups", "-name"),
    ("set_clock_groups", "-logically_exclusive"),
    ("set_clock_groups", "-physically_exclusive"),
    ("set_clock_groups", "-asynchronous"),
    ("set_clock_groups", "-group"),
    ("set_clock_groups", "-allow_paths"),
    ("set_input_delay", "-clock"),
    ("set_input_delay", "-rise"),
    ("set_input_delay", "-fall"),
    ("set_output_delay", "-clock"),
    ("set_output_delay", "-rise"),
    ("set_output_delay", "-fall"),
    ("set_load", "-min"),
    ("set_load", "-max"),
    ("set_load", "-pin_load"),
    ("set_load", "-wire_load"),
    ("set_driving_cell", "-lib_cell"),
    ("set_driving_cell", "-library"),
    ("set_driving_cell", "-pin"),
    ("set_driving_cell", "-from_pin"),
    ("set_driving_cell", "-rise"),
    ("set_driving_cell", "-fall"),
    ("set_driving_cell", "-min"),
    ("set_driving_cell", "-max"),
    ("set_driving_cell", "-input_transition_rise"),
    ("set_driving_cell", "-input_transition_fall"),
    ("set_input_transition", "-rise"),
    ("set_input_transition", "-fall"),
    ("set_input_transition", "-min"),
    ("set_input_transition", "-max"),
    ("set_false_path", "-setup"),
    ("set_false_path", "-hold"),
    ("set_false_path", "-rise_to"),
    ("set_false_path", "-fall_to"),
    ("set_multicycle_path", "-setup"),
    ("set_multicycle_path", "-hold"),
    ("set_multicycle_path", "-rise_to"),
    ("set_multicycle_path", "-fall_to"),
    ("set_multicycle_path", "-start"),
    ("set_multicycle_path", "-end"),
    ("set_max_delay", "-rise_to"),
    ("set_max_delay", "-fall_to"),
    ("set_units", "-time"),
    ("set_units", "-capacitance"),
    ("set_units", "-resistance"),
    ("set_units", "-voltage"),
    ("set_units", "-current"),
    ("set_units", "-power"),
];

/// The note of an option row that has no source.
const UNSOURCED_NOTE: &str = "unsourced, spelling from the model (#135)";

/// Every construct the reader knows, by (context, name). Anything not listed is unknown.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("top", "stored as a constraint"; "create_clock", "create_generated_clock",
        "set_clock_latency", "set_clock_uncertainty", "set_clock_groups", "set_input_delay",
        "set_output_delay", "set_load", "set_driving_cell", "set_input_transition",
        "set_false_path", "set_multicycle_path", "set_max_delay", "set_units",
        "current_design");
    Supported("top", "run by the evaluator, not stored"; "set", "expr", "list", "current_instance", "set_hierarchy_separator", "get_ports", "get_pins",
        "get_cells", "get_nets", "get_clocks", "all_inputs", "all_outputs", "all_registers");
    Warned("top", "the clock transition is not applied (#150)"; "set_clock_transition");
    Warned("top", "clocks stay ideal until propagation is supported (#121)";
        "set_propagated_clock");
    Warned("top", "the check is not done (#124)"; "set_min_pulse_width", "set_data_check");
    Ignored("top", "path groups are not used (#126)"; "group_path");
    Ignored("top", "case analysis is not applied, so more paths are timed (#127)";
        "set_case_analysis", "set_logic_zero", "set_logic_one", "set_logic_dc");
    Warned("top", "ideal network settings are not applied (#130)"; "set_ideal_network",
        "set_ideal_latency", "set_ideal_transition");
    Ignored("top", "a design rule limit is not checked"; "set_max_fanout");
    Error("top", "time borrowing limits are not supported, borrowing would be unlimited and \
        results optimistic"; "set_max_time_borrow");
    Error("top", "derating is not supported, results would be optimistic (#122)";
        "set_timing_derate");
    Error("top", "Tcl control flow and file inclusion are not supported (#141)"; "foreach",
        "proc", "source");

    Supported("create_clock", ""; "-name", "-period", "-add");
    Supported("create_clock", UNSOURCED_NOTE; "-waveform");
    Supported("create_clock argument", ""; "objects");
    Ignored("create_clock", "comments are dropped"; "-comment");
    Supported("create_generated_clock", ""; "-name", "-source", "-master_clock", "-divide_by", "-multiply_by", "-edges", "-invert", "-add");
    Supported("create_generated_clock argument", ""; "objects");
    Ignored("create_generated_clock", "comments are dropped"; "-comment");
    Supported("set_clock_latency", UNSOURCED_NOTE; "-source", "-rise", "-fall", "-min", "-max", "-early", "-late", "-clock");
    Supported("set_clock_latency argument", ""; "value", "objects");
    Ignored("set_clock_latency", "comments are dropped"; "-comment");
    Supported("set_clock_uncertainty", UNSOURCED_NOTE; "-setup", "-hold", "-from", "-to", "-rise_from", "-fall_from", "-rise_to", "-fall_to");
    Supported("set_clock_uncertainty argument", ""; "value", "objects");
    Ignored("set_clock_uncertainty", "comments are dropped"; "-comment");
    Supported("set_clock_groups", UNSOURCED_NOTE; "-name", "-logically_exclusive", "-physically_exclusive", "-asynchronous", "-group", "-allow_paths");
    Ignored("set_clock_groups", "comments are dropped"; "-comment");
    Supported("set_input_delay", ""; "-clock_fall", "-add_delay", "-min", "-max");
    Supported("set_input_delay", UNSOURCED_NOTE; "-clock", "-rise", "-fall");
    Supported("set_input_delay argument", ""; "value", "objects");
    Ignored("set_input_delay", "comments are dropped"; "-comment");
    Supported("set_output_delay", ""; "-clock_fall", "-add_delay", "-min", "-max");
    Supported("set_output_delay", UNSOURCED_NOTE; "-clock", "-rise", "-fall");
    Supported("set_output_delay argument", ""; "value", "objects");
    Ignored("set_output_delay", "comments are dropped"; "-comment");
    Supported("set_load", UNSOURCED_NOTE; "-min", "-max", "-pin_load", "-wire_load");
    Supported("set_load argument", ""; "value", "objects");
    Ignored("set_load", "comments are dropped"; "-comment");
    Supported("set_driving_cell", UNSOURCED_NOTE; "-lib_cell", "-library", "-pin", "-from_pin", "-rise", "-fall", "-min", "-max", "-input_transition_rise", "-input_transition_fall");
    Supported("set_driving_cell argument", ""; "objects");
    Ignored("set_driving_cell", "comments are dropped"; "-comment");
    Supported("set_input_transition", UNSOURCED_NOTE; "-rise", "-fall", "-min", "-max");
    Supported("set_input_transition argument", ""; "value", "objects");
    Ignored("set_input_transition", "comments are dropped"; "-comment");
    Supported("set_false_path", ""; "-from", "-through", "-to");
    Supported("set_false_path", UNSOURCED_NOTE; "-setup", "-hold", "-rise_to", "-fall_to");
    Ignored("set_false_path", "comments are dropped"; "-comment");
    Supported("set_multicycle_path", ""; "-from", "-through", "-to");
    Supported("set_multicycle_path", UNSOURCED_NOTE; "-setup", "-hold", "-rise_to", "-fall_to", "-start", "-end");
    Supported("set_multicycle_path argument", ""; "value");
    Ignored("set_multicycle_path", "comments are dropped"; "-comment");
    Supported("set_max_delay", ""; "-from", "-through", "-to");
    Supported("set_max_delay", UNSOURCED_NOTE; "-rise_to", "-fall_to");
    Supported("set_max_delay argument", ""; "value");
    Ignored("set_max_delay", "comments are dropped"; "-comment");
    Supported("set_units", UNSOURCED_NOTE; "-time", "-capacitance", "-resistance", "-voltage", "-current", "-power");
    Supported("current_design argument", ""; "name");
    Error("create_generated_clock", "edge shifts are not supported"; "-edge_shift");
    Error("create_generated_clock", "duty cycles are not supported"; "-duty_cycle");
    Error("create_generated_clock", "combinational generated clocks are not supported";
        "-combinational");

    Supported("get_ports", ""; "-regexp", "-nocase", "-hierarchical");
    Supported("get_pins", ""; "-regexp", "-nocase", "-hierarchical");
    Supported("get_cells", ""; "-regexp", "-nocase", "-hierarchical");
    Supported("get_nets", ""; "-regexp", "-nocase", "-hierarchical");
    Supported("get_clocks", ""; "-regexp", "-nocase", "-hierarchical");
    Supported("get_ports argument", ""; "patterns");
    Supported("get_pins argument", ""; "patterns");
    Supported("get_cells argument", ""; "patterns");
    Supported("get_nets argument", ""; "patterns");
    Supported("get_clocks argument", ""; "patterns");
    Ignored("get_ports", "queries never print"; "-quiet");
    Ignored("get_pins", "queries never print"; "-quiet");
    Ignored("get_cells", "queries never print"; "-quiet");
    Ignored("get_nets", "queries never print"; "-quiet");
    Ignored("get_clocks", "queries never print"; "-quiet");
    Supported("get_pins", ""; "-hsc");
    Supported("get_nets", ""; "-hsc");
    Supported("all_registers", ""; "-hsc", "-clock", "-cells", "-data_pins", "-clock_pins",
        "-output_pins");
    Supported("set argument", ""; "name", "value");
};

/// Finds the row for `name` inside `context`.
#[must_use]
pub fn find(context: &str, name: &str) -> Option<&'static Construct> {
    crate::coverage::lookup(CONSTRUCTS, context, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coverage::Support;
    use std::collections::BTreeSet;

    #[test]
    fn supported_rows_match_model() {
        let rows: BTreeSet<&str> = CONSTRUCTS
            .iter()
            .filter(|c| c.context == "top" && c.support == Support::Supported)
            .map(|c| c.name)
            .collect();
        let model: BTreeSet<&str> = PARSED.iter().chain(EVALUATED).copied().collect();
        assert_eq!(rows, model);
        assert_eq!(
            model.len(),
            PARSED.len() + EVALUATED.len(),
            "a name is in both"
        );
    }

    #[test]
    fn no_row_twice() {
        let mut seen = BTreeSet::new();
        for c in CONSTRUCTS {
            assert!(seen.insert((c.context, c.name)), "{} {}", c.context, c.name);
        }
    }

    #[test]
    fn option_contexts_name_known_commands() {
        let known: BTreeSet<&str> = PARSED.iter().chain(EVALUATED).copied().collect();
        for c in CONSTRUCTS.iter().filter(|c| c.context != "top") {
            let cmd = c.context.strip_suffix(" argument").unwrap_or(c.context);
            assert!(known.contains(cmd), "context {}", c.context);
        }
    }

    #[test]
    fn issues_are_named() {
        let row = |n| find("top", n).unwrap();
        assert_eq!(row("set_timing_derate").support, Support::Error);
        assert!(row("set_timing_derate").note.contains("#122"));
        assert_eq!(row("set_propagated_clock").support, Support::Warned);
        assert!(row("set_propagated_clock").note.contains("#121"));
        for cmd in ["foreach", "proc", "source"] {
            let row = find("top", cmd).unwrap();
            assert_eq!(row.support, Support::Error, "{cmd}");
            assert!(row.note.contains("#141"), "{cmd}");
        }
        assert_eq!(row("set_max_time_borrow").support, Support::Error);
        assert!(find("top", "no_such_command").is_none());
    }

    #[test]
    fn comment_is_ignored_on_constraint_commands() {
        for cmd in PARSED
            .iter()
            .filter(|c| !matches!(**c, "set_units" | "current_design"))
        {
            let row = find(cmd, "-comment").unwrap_or_else(|| panic!("{cmd}"));
            assert_eq!(row.support, Support::Ignored, "{cmd}");
        }
    }

    use sc_db::constraints::{
        ClockSel, Cmd, EarlyLate, GroupKind, IoDir, LoadKind, MinMax, ObjSpec, PathSpec, Query,
        QueryKind, RiseFall, SetupHold, SrcSpan, StartEnd, Unit,
    };

    type Row = (String, &'static str);

    fn args(cmd: &str, names: &[&'static str]) -> Vec<Row> {
        names
            .iter()
            .map(|n| (format!("{cmd} argument"), *n))
            .collect()
    }

    fn opts(cmd: &str, names: &[&'static str]) -> Vec<Row> {
        names.iter().map(|n| (cmd.to_owned(), *n)).collect()
    }

    /// The rows each field of a query needs. Every field is named, so a new field fails to
    /// compile until it is handled here.
    fn query_rows(q: &Query) -> Vec<Row> {
        let Query {
            kind,
            patterns: _,
            regexp: _,
            nocase: _,
            hierarchical: _,
            reg_clocks: _,
            reg_result: _,
            at: _,
        } = q;
        let (cmd, get) = match kind {
            QueryKind::Ports => ("get_ports", true),
            QueryKind::Pins => ("get_pins", true),
            QueryKind::Cells => ("get_cells", true),
            QueryKind::Nets => ("get_nets", true),
            QueryKind::Clocks => ("get_clocks", true),
            QueryKind::AllInputs => ("all_inputs", false),
            QueryKind::AllOutputs => ("all_outputs", false),
            QueryKind::AllRegisters => ("all_registers", false),
        };
        let mut rows = Vec::new();
        if get {
            rows.extend(args(cmd, &["patterns"]));
            rows.extend(opts(cmd, &["-regexp", "-nocase", "-hierarchical"]));
        }
        if *kind == QueryKind::AllRegisters {
            rows.extend(opts(
                cmd,
                &[
                    "-clock",
                    "-cells",
                    "-data_pins",
                    "-clock_pins",
                    "-output_pins",
                ],
            ));
        }
        rows
    }

    /// The rows each field of a command needs. Every field is named, so a new field fails to
    /// compile until it is handled here.
    #[allow(clippy::too_many_lines)]
    fn cmd_rows(cmd: &Cmd) -> Vec<Row> {
        match cmd {
            Cmd::CurrentDesign { name: _ } => args("current_design", &["name"]),
            Cmd::SetUnits {
                time: _,
                capacitance: _,
                resistance: _,
                voltage: _,
                current: _,
                power: _,
            } => opts(
                "set_units",
                &[
                    "-time",
                    "-capacitance",
                    "-resistance",
                    "-voltage",
                    "-current",
                    "-power",
                ],
            ),
            Cmd::CreateClock {
                name: _,
                period: _,
                waveform: _,
                sources: _,
                add: _,
            } => [
                opts("create_clock", &["-name", "-period", "-waveform", "-add"]),
                args("create_clock", &["objects"]),
            ]
            .concat(),
            Cmd::CreateGeneratedClock {
                name: _,
                source: _,
                master: _,
                divide_by: _,
                multiply_by: _,
                edges: _,
                invert: _,
                add: _,
                targets: _,
            } => [
                opts(
                    "create_generated_clock",
                    &[
                        "-name",
                        "-source",
                        "-master_clock",
                        "-divide_by",
                        "-multiply_by",
                        "-edges",
                        "-invert",
                        "-add",
                    ],
                ),
                args("create_generated_clock", &["objects"]),
            ]
            .concat(),
            Cmd::SetClockLatency {
                value: _,
                source: _,
                rf: _,
                mm: _,
                el: _,
                clocks: _,
                objects: _,
            } => [
                opts(
                    "set_clock_latency",
                    &[
                        "-source", "-rise", "-fall", "-min", "-max", "-early", "-late", "-clock",
                    ],
                ),
                args("set_clock_latency", &["value", "objects"]),
            ]
            .concat(),
            Cmd::SetClockUncertainty {
                value: _,
                sh: _,
                from,
                to,
                objects: _,
            } => {
                for sel in from.iter().chain(to) {
                    let ClockSel { edge: _, clocks: _ } = sel;
                }
                [
                    opts(
                        "set_clock_uncertainty",
                        &[
                            "-setup",
                            "-hold",
                            "-from",
                            "-to",
                            "-rise_from",
                            "-fall_from",
                            "-rise_to",
                            "-fall_to",
                        ],
                    ),
                    args("set_clock_uncertainty", &["value", "objects"]),
                ]
                .concat()
            }
            Cmd::SetClockGroups {
                name: _,
                kind: _,
                groups: _,
                allow_paths: _,
            } => opts(
                "set_clock_groups",
                &[
                    "-name",
                    "-logically_exclusive",
                    "-physically_exclusive",
                    "-asynchronous",
                    "-group",
                    "-allow_paths",
                ],
            ),
            Cmd::SetIoDelay {
                dir,
                value: _,
                clock: _,
                clock_fall: _,
                add_delay: _,
                rf: _,
                mm: _,
                ports: _,
            } => {
                let c = match dir {
                    IoDir::Input => "set_input_delay",
                    IoDir::Output => "set_output_delay",
                };
                [
                    opts(
                        c,
                        &[
                            "-clock",
                            "-clock_fall",
                            "-add_delay",
                            "-rise",
                            "-fall",
                            "-min",
                            "-max",
                        ],
                    ),
                    args(c, &["value", "objects"]),
                ]
                .concat()
            }
            Cmd::SetLoad {
                value: _,
                mm: _,
                kind: _,
                objects: _,
            } => [
                opts("set_load", &["-min", "-max", "-pin_load", "-wire_load"]),
                args("set_load", &["value", "objects"]),
            ]
            .concat(),
            Cmd::SetDrivingCell {
                lib_cell: _,
                library: _,
                pin: _,
                from_pin: _,
                rf: _,
                mm: _,
                input_transition_rise: _,
                input_transition_fall: _,
                ports: _,
            } => [
                opts(
                    "set_driving_cell",
                    &[
                        "-lib_cell",
                        "-library",
                        "-pin",
                        "-from_pin",
                        "-rise",
                        "-fall",
                        "-min",
                        "-max",
                        "-input_transition_rise",
                        "-input_transition_fall",
                    ],
                ),
                args("set_driving_cell", &["objects"]),
            ]
            .concat(),
            Cmd::SetInputTransition {
                value: _,
                rf: _,
                mm: _,
                ports: _,
            } => [
                opts("set_input_transition", &["-rise", "-fall", "-min", "-max"]),
                args("set_input_transition", &["value", "objects"]),
            ]
            .concat(),
            Cmd::SetFalsePath { sh: _, rf: _, path } => {
                let PathSpec {
                    from: _,
                    to: _,
                    through: _,
                } = path;
                opts(
                    "set_false_path",
                    &[
                        "-setup", "-hold", "-rise_to", "-fall_to", "-from", "-through", "-to",
                    ],
                )
            }
            Cmd::SetMulticyclePath {
                multiplier: _,
                sh: _,
                rf: _,
                reference: _,
                path,
            } => {
                let PathSpec {
                    from: _,
                    to: _,
                    through: _,
                } = path;
                [
                    opts(
                        "set_multicycle_path",
                        &[
                            "-setup", "-hold", "-rise_to", "-fall_to", "-start", "-end", "-from",
                            "-through", "-to",
                        ],
                    ),
                    args("set_multicycle_path", &["value"]),
                ]
                .concat()
            }
            Cmd::SetMaxDelay {
                value: _,
                rf: _,
                path,
            } => {
                let PathSpec {
                    from: _,
                    to: _,
                    through: _,
                } = path;
                [
                    opts(
                        "set_max_delay",
                        &["-rise_to", "-fall_to", "-from", "-through", "-to"],
                    ),
                    args("set_max_delay", &["value"]),
                ]
                .concat()
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn samples() -> Vec<Cmd> {
        let o: Vec<ObjSpec> = Vec::new();
        let path = || PathSpec {
            from: Vec::new(),
            to: Vec::new(),
            through: Vec::new(),
        };
        let io = |dir| Cmd::SetIoDelay {
            dir,
            value: 0.0,
            clock: None,
            clock_fall: false,
            add_delay: false,
            rf: RiseFall::Both,
            mm: MinMax::Both,
            ports: Vec::new(),
        };
        vec![
            Cmd::CurrentDesign {
                name: String::new(),
            },
            Cmd::SetUnits {
                time: None::<Unit>,
                capacitance: None,
                resistance: None,
                voltage: None,
                current: None,
                power: None,
            },
            Cmd::CreateClock {
                name: None,
                period: 1.0,
                waveform: None,
                sources: o.clone(),
                add: false,
            },
            Cmd::CreateGeneratedClock {
                name: None,
                source: o.clone(),
                master: None,
                divide_by: None,
                multiply_by: None,
                edges: None,
                invert: false,
                add: false,
                targets: o.clone(),
            },
            Cmd::SetClockLatency {
                value: 0.0,
                source: false,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                el: EarlyLate::Both,
                clocks: o.clone(),
                objects: o.clone(),
            },
            Cmd::SetClockUncertainty {
                value: 0.0,
                sh: SetupHold::Both,
                from: None,
                to: None,
                objects: o.clone(),
            },
            Cmd::SetClockGroups {
                name: None,
                kind: GroupKind::Asynchronous,
                groups: Vec::new(),
                allow_paths: false,
            },
            io(IoDir::Input),
            io(IoDir::Output),
            Cmd::SetLoad {
                value: 0.0,
                mm: MinMax::Both,
                kind: LoadKind::Total,
                objects: o.clone(),
            },
            Cmd::SetDrivingCell {
                lib_cell: String::new(),
                library: None,
                pin: None,
                from_pin: None,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                input_transition_rise: None,
                input_transition_fall: None,
                ports: o.clone(),
            },
            Cmd::SetInputTransition {
                value: 0.0,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ports: o,
            },
            Cmd::SetFalsePath {
                sh: SetupHold::Both,
                rf: RiseFall::Both,
                path: path(),
            },
            Cmd::SetMulticyclePath {
                multiplier: 1,
                sh: None,
                rf: RiseFall::Both,
                reference: None::<StartEnd>,
                path: path(),
            },
            Cmd::SetMaxDelay {
                value: 0.0,
                rf: RiseFall::Both,
                path: path(),
            },
        ]
    }

    #[test]
    fn every_model_field_has_a_row() {
        let mut commands = BTreeSet::new();
        for cmd in samples() {
            for (ctx, name) in cmd_rows(&cmd) {
                commands.insert(ctx.strip_suffix(" argument").unwrap_or(&ctx).to_owned());
                let row = find(&ctx, name).unwrap_or_else(|| panic!("no row {ctx} {name}"));
                assert_eq!(row.support, Support::Supported, "{ctx} {name}");
            }
        }
        let parsed: BTreeSet<String> = PARSED.iter().map(|c| (*c).to_owned()).collect();
        assert_eq!(commands, parsed);
        for kind in [
            QueryKind::Ports,
            QueryKind::Pins,
            QueryKind::Cells,
            QueryKind::Nets,
            QueryKind::Clocks,
            QueryKind::AllInputs,
            QueryKind::AllOutputs,
            QueryKind::AllRegisters,
        ] {
            let q = Query {
                kind,
                patterns: Vec::new(),
                regexp: false,
                nocase: false,
                hierarchical: false,
                reg_clocks: Vec::new(),
                reg_result: None,
                at: SrcSpan { start: 0, end: 0 },
            };
            for (ctx, name) in query_rows(&q) {
                let row = find(&ctx, name).unwrap_or_else(|| panic!("no row {ctx} {name}"));
                assert_eq!(row.support, Support::Supported, "{ctx} {name}");
            }
        }
    }

    #[test]
    fn query_options_match_the_evaluator() {
        let queries: Vec<&str> = EVALUATED
            .iter()
            .copied()
            .filter(|n| !GENERAL.contains(n))
            .collect();
        let mut candidates: BTreeSet<&str> = BTreeSet::from(["-bogus"]);
        for c in CONSTRUCTS.iter().filter(|c| queries.contains(&c.context)) {
            candidates.insert(c.name);
        }
        for q in &queries {
            let in_table: BTreeSet<&str> = CONSTRUCTS
                .iter()
                .filter(|c| c.context == *q)
                .map(|c| c.name)
                .collect();
            let accepted: BTreeSet<&str> = candidates
                .iter()
                .copied()
                .filter(|opt| {
                    let src = format!("x [{q} {opt} v]");
                    let (_, d) = crate::sdc::eval::eval(src.as_bytes(), "t.sdc");
                    !d.iter().any(|d| d.code.as_str() == "SDC0006")
                })
                .collect();
            assert_eq!(accepted, in_table, "{q}");
        }
    }

    #[test]
    fn unsourced_rows_are_exactly_the_list() {
        let marked: BTreeSet<(&str, &str)> = CONSTRUCTS
            .iter()
            .filter(|c| c.note.starts_with("unsourced"))
            .map(|c| (c.context, c.name))
            .collect();
        let listed: BTreeSet<(&str, &str)> = UNSOURCED.iter().copied().collect();
        assert_eq!(marked, listed);
        assert_eq!(listed.len(), UNSOURCED.len(), "a row is listed twice");
        // Every row of the list is a supported option: it has no other source than the model.
        for (ctx, name) in UNSOURCED {
            assert_eq!(find(ctx, name).unwrap().support, Support::Supported);
        }
    }
}
