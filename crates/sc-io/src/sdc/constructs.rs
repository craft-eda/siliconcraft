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
//! note. A gap that can make results optimistic is an error.

use crate::coverage::{Construct, Support, construct_table};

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

/// The commands the evaluator runs itself: `set`, `expr` and the object queries.
pub const EVALUATED: &[&str] = &[
    "set",
    "expr",
    "get_ports",
    "get_pins",
    "get_cells",
    "get_nets",
    "get_clocks",
    "all_inputs",
    "all_outputs",
    "all_registers",
];

/// Every construct the reader knows, by (context, name). Anything not listed is unknown.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("top", "stored as a constraint"; "create_clock", "create_generated_clock",
        "set_clock_latency", "set_clock_uncertainty", "set_clock_groups", "set_input_delay",
        "set_output_delay", "set_load", "set_driving_cell", "set_input_transition",
        "set_false_path", "set_multicycle_path", "set_max_delay", "set_units",
        "current_design");
    Supported("top", "run by the evaluator, not stored"; "set", "expr", "get_ports", "get_pins",
        "get_cells", "get_nets", "get_clocks", "all_inputs", "all_outputs", "all_registers");
    Ignored("top", "the clock transition is not applied (#121 covers propagated clocks)";
        "set_clock_transition");
    Ignored("top", "clocks stay ideal until propagation is supported (#121)";
        "set_propagated_clock");
    Ignored("top", "the check is not done (#124)"; "set_min_pulse_width", "set_data_check");
    Ignored("top", "path groups are not used (#126)"; "group_path");
    Ignored("top", "case analysis is not applied, so more paths are timed (#127)";
        "set_case_analysis", "set_logic_zero", "set_logic_one", "set_logic_dc");
    Ignored("top", "ideal network settings are not applied (#130)"; "set_ideal_network",
        "set_ideal_latency", "set_ideal_transition");
    Ignored("top", "time borrowing limits are not applied"; "set_max_time_borrow");
    Ignored("top", "a design rule limit is not checked"; "set_max_fanout");
    Error("top", "derating is not supported, results would be optimistic (#122)";
        "set_timing_derate");

    Supported("create_clock", ""; "-name", "-period", "-waveform", "-add");
    Supported("create_clock argument", ""; "objects");
    Ignored("create_clock", "comments are dropped"; "-comment");
    Supported("create_generated_clock", ""; "-name", "-source", "-master_clock", "-divide_by",
        "-multiply_by", "-edges", "-invert", "-add");
    Supported("create_generated_clock argument", ""; "objects");
    Error("create_generated_clock", "edge shifts are not supported"; "-edge_shift");
    Error("create_generated_clock", "duty cycles are not supported"; "-duty_cycle");
    Error("create_generated_clock", "combinational generated clocks are not supported";
        "-combinational");
    Ignored("create_generated_clock", "comments are dropped"; "-comment");
    Supported("set_clock_latency", ""; "-source", "-rise", "-fall", "-min", "-max", "-early",
        "-late", "-clock");
    Supported("set_clock_latency argument", ""; "value", "objects");
    Ignored("set_clock_latency", "comments are dropped"; "-comment");
    Supported("set_clock_uncertainty", ""; "-setup", "-hold", "-from", "-to");
    Supported("set_clock_uncertainty argument", ""; "value", "objects");
    Ignored("set_clock_uncertainty", "comments are dropped"; "-comment");
    Supported("set_clock_groups", ""; "-name", "-logically_exclusive", "-physically_exclusive",
        "-asynchronous", "-group", "-allow_paths");
    Ignored("set_clock_groups", "comments are dropped"; "-comment");
    Supported("set_input_delay", ""; "-clock", "-clock_fall", "-add_delay", "-rise", "-fall",
        "-min", "-max");
    Supported("set_input_delay argument", ""; "value", "objects");
    Ignored("set_input_delay", "comments are dropped"; "-comment");
    Supported("set_output_delay", ""; "-clock", "-clock_fall", "-add_delay", "-rise", "-fall",
        "-min", "-max");
    Supported("set_output_delay argument", ""; "value", "objects");
    Ignored("set_output_delay", "comments are dropped"; "-comment");
    Supported("set_load", ""; "-min", "-max", "-pin_load", "-wire_load");
    Supported("set_load argument", ""; "value", "objects");
    Ignored("set_load", "comments are dropped"; "-comment");
    Supported("set_driving_cell", ""; "-lib_cell", "-library", "-pin", "-from_pin", "-rise",
        "-fall", "-min", "-max", "-input_transition_rise", "-input_transition_fall");
    Supported("set_driving_cell argument", ""; "objects");
    Ignored("set_driving_cell", "comments are dropped"; "-comment");
    Supported("set_input_transition", ""; "-rise", "-fall", "-min", "-max");
    Supported("set_input_transition argument", ""; "value", "objects");
    Ignored("set_input_transition", "comments are dropped"; "-comment");
    Supported("set_false_path", ""; "-setup", "-hold", "-rise_to", "-fall_to", "-from",
        "-through", "-to");
    Ignored("set_false_path", "comments are dropped"; "-comment");
    Supported("set_multicycle_path", ""; "-setup", "-hold", "-rise_to", "-fall_to", "-start",
        "-end", "-from", "-through", "-to");
    Supported("set_multicycle_path argument", ""; "value");
    Ignored("set_multicycle_path", "comments are dropped"; "-comment");
    Supported("set_max_delay", ""; "-rise_to", "-fall_to", "-from", "-through", "-to");
    Supported("set_max_delay argument", ""; "value");
    Ignored("set_max_delay", "comments are dropped"; "-comment");
    Supported("set_units", ""; "-time", "-capacitance", "-resistance", "-voltage", "-current",
        "-power");
    Supported("current_design argument", ""; "name");

    Supported("get_ports", ""; "-regexp", "-nocase");
    Supported("get_pins", ""; "-regexp", "-nocase", "-hierarchical");
    Supported("get_cells", ""; "-regexp", "-nocase", "-hierarchical");
    Supported("get_nets", ""; "-regexp", "-nocase", "-hierarchical");
    Supported("get_clocks", ""; "-regexp", "-nocase");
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
    Supported("all_registers", ""; "-clock", "-cells", "-data_pins", "-clock_pins",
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
        assert_eq!(row("set_propagated_clock").support, Support::Ignored);
        assert!(row("set_propagated_clock").note.contains("#121"));
        assert!(find("top", "foreach").is_none());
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
}
