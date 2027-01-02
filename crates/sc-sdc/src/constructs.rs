//! The SDC construct table: what the reader stores, evaluates, drops and rejects.
//!
//! The context `top` holds the commands. The options of a command are in the context named
//! after it, written as in the file (`-period`). Positional arguments are in the context
//! `<command> argument`. The table has a row for every command and argument of the SDC 2.2
//! application note (`data/sdc-inventory.tsv`, checked both ways), and a few rows the note does
//! not list, which the inventory marks `extra`. A name that is not listed is unknown (`SDC0004`
//! for a command, `SDC0006` for an option), and the reader rejects it.
//!
//! A gap that can make results optimistic or let a timing violation go unreported is an error.
//! One that the timing spec accepts and an issue tracks is skipped with a warning (`Warned`,
//! `SDC0015`) that says what is not applied or not done. A gap that changes no timing result, only adds pessimism or
//! concerns a limit that is not a timing check is ignored with a note (`SDC0003`). The options
//! of a command that is skipped or refused carry the class and note of the command.

use crate::coverage::Construct;
use craft_api::construct_table;

/// The commands the reader turns into a constraint, one per `Cmd` variant of the model
/// (`set_input_delay` and `set_output_delay` share one).
pub const PARSED: &[&str] = &[
    "create_clock",
    "create_generated_clock",
    "set_clock_latency",
    "set_clock_transition",
    "set_clock_uncertainty",
    "set_clock_groups",
    "set_input_delay",
    "set_output_delay",
    "set_load",
    "set_driving_cell",
    "set_input_transition",
    "set_case_analysis",
    "set_ideal_network",
    "set_propagated_clock",
    "set_max_transition",
    "set_max_capacitance",
    "set_max_fanout",
    "set_false_path",
    "set_multicycle_path",
    "set_max_delay",
    "set_units",
    "current_design",
    "set_sense",
    "set_disable_clock_gating_check",
    "set_dont_touch",
];

/// The general-purpose and Tcl dialect commands among the evaluated ones, and the spellings and
/// forms the evaluator rewrites (`get_clock`, `set_clock_sense`, `load_of`); the rest are
/// object queries with options of their own.
pub const GENERAL: &[&str] = &[
    "if",
    "add_to_collection",
    "append_to_collection",
    "get_clock",
    "load_of",
    "set_clock_sense",
    "sizeof_collection",
    "set",
    "expr",
    "list",
    "current_instance",
    "set_hierarchy_separator",
];

/// The commands the evaluator runs itself: the general-purpose commands `set`, `expr`, `list`,
/// `current_instance` and `set_hierarchy_separator`, the Tcl `if` and the collection commands
/// `add_to_collection` and `sizeof_collection` (not in SDC 2.2), and the object queries.
pub const EVALUATED: &[&str] = &[
    "if",
    "add_to_collection",
    "append_to_collection",
    "get_clock",
    "load_of",
    "set_clock_sense",
    "sizeof_collection",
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

/// Every construct the reader knows, by (context, name). Anything not listed is unknown.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("top", "stored as a constraint";
        "set_driving_cell", "set_input_transition", "set_load", "create_clock",
        "create_generated_clock", "set_clock_groups", "set_clock_latency", "set_clock_transition", "set_clock_uncertainty",
        "set_ideal_network", "set_propagated_clock", "set_case_analysis", "set_max_transition", "set_max_capacitance", "set_max_fanout",
        "set_input_delay", "set_output_delay", "set_false_path", "set_max_delay",
        "set_multicycle_path", "current_design", "set_units");
    Supported("top", "run by the evaluator, not stored";
        "get_clocks", "get_ports", "all_inputs", "all_outputs", "get_cells", "get_pins", "get_nets",
        "all_registers", "current_instance", "expr", "list", "set", "set_hierarchy_separator",
        "if", "add_to_collection", "sizeof_collection", "append_to_collection");
    Supported("top", "an alias of `get_clocks`, not in SDC 2.2"; "get_clock");
    Supported("top", "an alias of `set_sense`, not in SDC 2.2; the command tables of the parser package for SDC 1.7 to 2.0 name it `set_clock_sense`"; "set_clock_sense");
    Supported("top", "Tcl dialect form for the capacitance of a library pin, `library/cell/pin`; not in SDC 2.2"; "load_of");
    Supported("top", "stored as a constraint, not in SDC 2.2"; "set_disable_clock_gating_check");
    Supported("set_disable_clock_gating_check argument", ""; "object_list");
    Supported("top", "stored as a constraint, not in SDC 2.2; optimisation and mapping leave the objects as they are"; "set_dont_touch");
    Supported("set_dont_touch argument", ""; "object_list", "value");
    Ignored("top", "printing has no effect on timing"; "puts");
    Ignored("top", "an optimisation directive, it does not change timing"; "set_size_only");
    Warned("top", "the check is not done"; "set_data_check", "set_min_pulse_width");
    Warned("top", "the ideal latency is not applied, so the ideal network keeps zero latency";
        "set_ideal_latency");
    Warned("top", "the ideal transition is not applied, so the ideal network keeps zero transition";
        "set_ideal_transition");
    Ignored("top", "a design rule limit is not checked"; "set_min_capacitance");
    Ignored("top", "path groups are not used"; "group_path");
    Error("top", "disabled arcs are not applied, so a loop could be broken elsewhere and a path lost"; "set_disable_timing");
    Ignored("top", "the area limit is not checked"; "set_max_area");
    Ignored("top", "power intent does not change timing and is not used";
        "create_voltage_area", "set_level_shifter_strategy", "set_level_shifter_threshold");
    Ignored("top", "power limits are not checked";
        "set_max_dynamic_power", "set_max_leakage_power");
    Ignored("top", "case analysis is not applied, so more paths are timed";
        "set_logic_dc", "set_logic_one", "set_logic_zero");
    Error("top", "operating conditions are not applied, so delays could be too low";
        "set_operating_conditions");
    Error("top", "wire load models are not applied, so wire delay could be too low";
        "set_wire_load_min_block_size", "set_wire_load_model",
        "set_wire_load_selection_group");
    Ignored("top", "the mode only picks which wire load model a net takes, and no wire load model is applied";
        "set_wire_load_mode");
    Error("top", "port drive resistance is not applied, so delays could be too low"; "set_drive");
    Error("top", "fanout loads are not applied, so delays could be too low";
        "set_fanout_load", "set_port_fanout_number");
    Warned("top", "the margins of the gating checks are not applied, because no gating check is done";
        "set_clock_gating_check");
    Error("top", "jitter is not applied, so timing could be optimistic"; "set_clock_jitter");
    Error("top", "time borrowing limits are not supported, borrowing would be unlimited and results optimistic";
        "set_max_time_borrow");
    Error("top", "net resistance is not applied, so wire delay could be too low"; "set_resistance");
    Error("top", "derating is not supported, results would be optimistic";
        "set_timing_derate");
    Supported("top", "stored as a constraint"; "set_sense");
    Error("top", "minimum delay constraints are not checked, so violations could be missed";
        "set_min_delay");
    Error("top", "voltages are not applied, so delays could be too low"; "set_voltage");
    Error("top", "the query is not supported; name the clocks with `get_clocks`"; "all_clocks");
    Error("top", "library objects are not supported"; "get_libs", "get_lib_cells", "get_lib_pins");
    Error("top", "Tcl control flow and file inclusion are not supported";
        "foreach", "proc", "source");

    Error("set_operating_conditions", "operating conditions are not applied, so delays could be too low";
        "-library", "-analysis_type", "-max", "-min", "-max_library", "-min_library",
        "-object_list");

    Error("set_operating_conditions argument", "operating conditions are not applied, so delays could be too low";
        "condition");

    Error("set_wire_load_min_block_size argument", "wire load models are not applied, so wire delay could be too low";
        "size");

    Ignored("set_wire_load_mode argument", "the mode only picks which wire load model a net takes, and no wire load model is applied";
        "mode_name");

    Error("set_wire_load_model", "wire load models are not applied, so wire delay could be too low";
        "-name", "-library", "-min", "-max");

    Error("set_wire_load_model argument", "wire load models are not applied, so wire delay could be too low";
        "object_list");

    Error("set_wire_load_selection_group", "wire load models are not applied, so wire delay could be too low";
        "-library", "-min", "-max");

    Error("set_wire_load_selection_group argument", "wire load models are not applied, so wire delay could be too low";
        "group_name", "object_list");

    Error("set_drive", "port drive resistance is not applied, so delays could be too low";
        "-rise", "-fall", "-min", "-max");

    Error("set_drive argument", "port drive resistance is not applied, so delays could be too low";
        "resistance", "port_list");

    Supported("set_driving_cell", "";
        "-lib_cell", "-rise", "-fall", "-min", "-max", "-library", "-pin", "-from_pin",
        "-input_transition_rise", "-input_transition_fall");
    Error("set_driving_cell", "disabling scaling is not supported"; "-dont_scale");
    Ignored("set_driving_cell", "the port is still checked against the design-rule limits of the driving cell"; "-no_design_rule");
    Error("set_driving_cell", "a clock for the driving cell is not supported";
        "-clock", "-clock_fall");
    Ignored("set_driving_cell", "comments are dropped"; "-comment");

    Supported("set_driving_cell argument", ""; "objects");

    Error("set_fanout_load argument", "fanout loads are not applied, so delays could be too low";
        "value", "port_list");

    Supported("set_input_transition", ""; "-rise", "-fall", "-min", "-max");
    Error("set_input_transition", "a clock for the transition is not supported";
        "-clock", "-clock_fall");
    Ignored("set_input_transition", "comments are dropped"; "-comment");

    Supported("set_input_transition argument", ""; "value", "objects");

    Supported("set_load", ""; "-min", "-max", "-pin_load", "-wire_load");
    Error("set_load", "subtracting the pin load is not supported"; "-subtract_pin_load");
    Error("set_load", "a load per transition is not supported"; "-rise", "-fall");
    Ignored("set_load", "comments are dropped"; "-comment");

    Supported("set_load argument", ""; "value", "objects");

    Error("set_port_fanout_number argument", "fanout loads are not applied, so delays could be too low";
        "value", "port_list");

    Supported("set_max_capacitance", ""; "-clock_path", "-data_path");

    Supported("set_max_capacitance argument", ""; "value", "object_list");

    Ignored("set_min_capacitance argument", "a design rule limit is not checked";
        "value", "object_list");

    Supported("set_max_fanout argument", ""; "value", "object_list");

    Supported("set_max_transition", ""; "-clock_path", "-data_path", "-rise", "-fall");

    Supported("set_max_transition argument", ""; "value", "object_list");

    Supported("create_clock", ""; "-period", "-name", "-waveform", "-add");
    Ignored("create_clock", "comments are dropped"; "-comment");

    Supported("create_clock argument", ""; "objects");

    Supported("create_generated_clock", "";
        "-name", "-source", "-edges", "-divide_by", "-multiply_by", "-invert", "-add",
        "-master_clock");
    Error("create_generated_clock", "duty cycles are not supported"; "-duty_cycle");
    Error("create_generated_clock", "pre-inversion is not supported"; "-preinvert");
    Error("create_generated_clock", "edge shifts are not supported"; "-edge_shift");
    Error("create_generated_clock", "combinational generated clocks are not supported";
        "-combinational");
    Ignored("create_generated_clock", "comments are dropped"; "-comment");

    Supported("create_generated_clock argument", ""; "objects");

    Ignored("group_path", "path groups are not used";
        "-name", "-default", "-weight", "-from", "-rise_from", "-fall_from", "-to", "-rise_to",
        "-fall_to", "-through", "-rise_through", "-fall_through", "-comment");

    Warned("set_clock_gating_check", "the margins of the gating checks are not applied, because no gating check is done";
        "-setup", "-hold", "-rise", "-fall", "-high", "-low");

    Warned("set_clock_gating_check argument", "the margins of the gating checks are not applied, because no gating check is done";
        "object_list");

    Supported("set_clock_groups", "";
        "-group", "-logically_exclusive", "-physically_exclusive", "-asynchronous", "-allow_paths",
        "-name");
    Ignored("set_clock_groups", "comments are dropped"; "-comment");

    Error("set_clock_jitter", "jitter is not applied, so timing could be optimistic";
        "-clock", "-cycle", "-duty_cycle");

    Supported("set_clock_latency", "";
        "-rise", "-fall", "-min", "-max", "-source", "-late", "-early", "-clock");
    Error("set_clock_latency", "dynamic latency is not supported"; "-dynamic");
    Ignored("set_clock_latency", "comments are dropped"; "-comment");

    Supported("set_clock_latency argument", ""; "value", "objects");

    Supported("set_clock_transition", ""; "-rise", "-fall", "-min", "-max");

    Supported("set_clock_transition argument", ""; "transition", "clock_list");

    Supported("set_clock_uncertainty", "";
        "-from", "-rise_from", "-fall_from", "-to", "-rise_to", "-fall_to", "-setup", "-hold");
    Error("set_clock_uncertainty", "uncertainty per transition is not supported"; "-rise", "-fall");
    Ignored("set_clock_uncertainty", "comments are dropped"; "-comment");

    Supported("set_clock_uncertainty argument", ""; "value", "objects");

    Warned("set_data_check", "the check is not done";
        "-from", "-to", "-rise_from", "-fall_from", "-rise_to", "-fall_to", "-setup", "-hold",
        "-clock");

    Warned("set_data_check argument", "the check is not done"; "value");

    Error("set_disable_timing", "disabled arcs are not applied, so a loop could be broken elsewhere and a path lost";
        "-from", "-to");

    Error("set_disable_timing argument", "disabled arcs are not applied, so a loop could be broken elsewhere and a path lost";
        "cell_pin_list");

    Warned("set_ideal_latency", "the ideal latency is not applied, so the ideal network keeps zero latency";
        "-rise", "-fall", "-min", "-max");

    Warned("set_ideal_latency argument", "the ideal latency is not applied, so the ideal network keeps zero latency";
        "delay", "object_list");

    Supported("set_ideal_network", ""; "-no_propagate");

    Supported("set_ideal_network argument", ""; "object_list");

    Warned("set_ideal_transition", "the ideal transition is not applied, so the ideal network keeps zero transition";
        "-rise", "-fall", "-min", "-max");

    Warned("set_ideal_transition argument", "the ideal transition is not applied, so the ideal network keeps zero transition";
        "transition_time", "object_list");

    Supported("set_input_delay", "";
        "-clock", "-clock_fall", "-rise", "-fall", "-max", "-min", "-add_delay",
        "-reference_pin", "-network_latency_included", "-source_latency_included");
    Error("set_input_delay", "level sensitive clocking is not supported"; "-level_sensitive");
    Ignored("set_input_delay", "comments are dropped"; "-comment");

    Supported("set_input_delay argument", ""; "value", "objects");

    Error("set_max_time_borrow argument", "time borrowing limits are not supported, borrowing would be unlimited and results optimistic";
        "delay_value", "object_list");

    Warned("set_min_pulse_width", "the check is not done"; "-low", "-high");

    Warned("set_min_pulse_width argument", "the check is not done"; "value", "object_list");

    Supported("set_output_delay", "";
        "-clock", "-clock_fall", "-rise", "-fall", "-max", "-min", "-add_delay",
        "-reference_pin", "-network_latency_included", "-source_latency_included");
    Error("set_output_delay", "level sensitive clocking is not supported"; "-level_sensitive");
    Ignored("set_output_delay", "comments are dropped"; "-comment");

    Supported("set_output_delay argument", ""; "value", "objects");

    Supported("set_propagated_clock argument", ""; "object_list");

    Error("set_resistance", "net resistance is not applied, so wire delay could be too low";
        "-min", "-max");

    Error("set_resistance argument", "net resistance is not applied, so wire delay could be too low";
        "value", "net_list");

    Error("set_timing_derate", "derating is not supported, results would be optimistic";
        "-cell_delay", "-cell_check", "-net_delay", "-data", "-clock", "-early", "-late", "-rise",
        "-fall", "-static", "-dynamic", "-increment", "-aocvm_guardband", "-pocvm_guardband",
        "-pocvm_subtract_sigma_factor_from_nominal", "-pocvm_coefficient_scale_factor",
        "-min_period", "-min_pulse_width");

    Error("set_timing_derate argument", "derating is not supported, results would be optimistic";
        "derate_value", "object_list");

    Supported("set_sense", "";
        "-type", "-positive", "-negative", "-clock_leaf", "-stop_propagation", "-clocks");
    Error("set_sense", "no held reference defines it (SDC 2.2 p. 24 lists `-stop_propagation` only), so its effect is not known; a file that uses it needs an `sdc_skip` row";
        "-logical_stop_propagation");
    Error("set_sense", "this sense is not applied, so clock paths could be timed wrongly";
        "-non_unate", "-pulse");

    Supported("set_sense argument", ""; "pin_list");

    Supported("set_false_path", "";
        "-setup", "-hold", "-from", "-to", "-through", "-rise_to", "-fall_to", "-rise_through",
        "-fall_through");
    Error("set_false_path", "`-rise` and `-fall` are not supported"; "-rise", "-fall");
    Error("set_false_path", "a transition at the start is not supported";
        "-rise_from", "-fall_from");
    Ignored("set_false_path", "comments are dropped"; "-comment");

    Error("set_max_delay", "`-rise` and `-fall` are not supported"; "-rise", "-fall");
    Supported("set_max_delay", "";
        "-from", "-to", "-through", "-rise_to", "-fall_to", "-rise_through", "-fall_through");
    Error("set_max_delay", "a transition at the start is not supported";
        "-rise_from", "-fall_from");
    Error("set_max_delay", "ignoring clock latency is not supported"; "-ignore_clock_latency");
    Ignored("set_max_delay", "comments are dropped"; "-comment");
    Error("set_max_delay", "probe constraints are not supported"; "-probe");

    Supported("set_max_delay argument", ""; "value");

    Error("set_min_delay", "minimum delay constraints are not checked, so violations could be missed";
        "-rise", "-fall", "-from", "-to", "-through", "-rise_from", "-rise_to", "-rise_through",
        "-fall_from", "-fall_to", "-fall_through", "-ignore_clock_latency", "-comment", "-probe");

    Error("set_min_delay argument", "minimum delay constraints are not checked, so violations could be missed";
        "delay_value");

    Supported("set_multicycle_path", "";
        "-setup", "-hold", "-start", "-end", "-from", "-to", "-through", "-rise_to", "-fall_to",
        "-rise_through", "-fall_through");
    Error("set_multicycle_path", "`-rise` and `-fall` are not supported"; "-rise", "-fall");
    Error("set_multicycle_path", "a transition at the start is not supported";
        "-rise_from", "-fall_from");
    Ignored("set_multicycle_path", "comments are dropped"; "-comment");

    Supported("set_multicycle_path argument", ""; "value");

    Ignored("set_max_area argument", "the area limit is not checked"; "area_value");

    Ignored("create_voltage_area", "power intent does not change timing and is not used";
        "-name", "-coordinate", "-guard_band_x", "-guard_band_y");

    Ignored("create_voltage_area argument", "power intent does not change timing and is not used";
        "cell_list");

    Ignored("set_level_shifter_strategy", "power intent does not change timing and is not used";
        "-rule");

    Ignored("set_level_shifter_threshold", "power intent does not change timing and is not used";
        "-voltage", "-percent");

    Ignored("set_max_dynamic_power argument", "power limits are not checked"; "power", "unit");

    Ignored("set_max_leakage_power argument", "power limits are not checked"; "power", "unit");

    Supported("set_case_analysis argument", "";
        "value", "port_or_pin_list");

    Ignored("set_logic_dc argument", "case analysis is not applied, so more paths are timed";
        "port_list");

    Ignored("set_logic_one argument", "case analysis is not applied, so more paths are timed";
        "port_list");

    Ignored("set_logic_zero argument", "case analysis is not applied, so more paths are timed";
        "port_list");

    Error("set_voltage", "voltages are not applied, so delays could be too low";
        "-min", "-object_list");

    Error("set_voltage argument", "voltages are not applied, so delays could be too low";
        "max_case_voltage");

    Supported("current_design argument", ""; "name");

    Supported("get_clocks", ""; "-regexp", "-nocase", "-hierarchical");
    Ignored("get_clocks", "queries never print"; "-quiet");

    Supported("get_clocks argument", ""; "patterns");

    Supported("get_ports", ""; "-regexp", "-nocase", "-hierarchical");
    Ignored("get_ports", "queries never print"; "-quiet");

    Supported("get_ports argument", ""; "patterns");

    Error("all_inputs", "filtering by clock or trigger is not supported";
        "-level_sensitive", "-edge_triggered", "-clock");

    Error("all_outputs", "filtering by clock or trigger is not supported";
        "-level_sensitive", "-edge_triggered", "-clock");

    Supported("get_cells", ""; "-hierarchical", "-regexp", "-nocase", "-of_objects");
    Supported("get_cells", "Tcl dialect option, not in SDC 2.2"; "-filter");
    Ignored("get_cells", "queries never print"; "-quiet");

    Supported("get_cells argument", ""; "patterns");

    Supported("get_pins", ""; "-hierarchical", "-hsc", "-regexp", "-nocase", "-of_objects");
    Supported("get_pins", "Tcl dialect option, not in SDC 2.2"; "-filter", "-leaf");
    Ignored("get_pins", "queries never print"; "-quiet");

    Supported("get_pins argument", ""; "patterns");

    Supported("get_nets", ""; "-hierarchical", "-hsc", "-regexp", "-nocase", "-of_objects");
    Supported("get_nets", "Tcl dialect option, not in SDC 2.2"; "-segments");
    Ignored("get_nets", "queries never print"; "-quiet");

    Supported("get_nets argument", ""; "patterns");

    Error("get_libs", "library objects are not supported"; "-regexp", "-nocase");

    Error("get_libs argument", "library objects are not supported"; "patterns");

    Error("get_lib_cells", "library objects are not supported"; "-regexp", "-hsc", "-nocase");

    Error("get_lib_cells argument", "library objects are not supported"; "patterns");

    Error("get_lib_pins", "library objects are not supported"; "-regexp", "-nocase");

    Error("get_lib_pins argument", "library objects are not supported"; "patterns");

    Error("all_registers", "searching one level only is not supported"; "-no_hierarchy");
    Supported("all_registers", "";
        "-hsc", "-clock", "-rise_clock", "-fall_clock", "-cells", "-data_pins", "-clock_pins",
        "-output_pins");
    Error("all_registers", "this register pin set is not supported";
        "-slave_clock_pins", "-async_pins");
    Error("all_registers", "filtering registers by trigger is not supported";
        "-level_sensitive", "-edge_triggered", "-master_slave");

    Supported("current_instance argument", ""; "instance");

    Supported("expr argument", ""; "args");
    Supported("if argument", ""; "condition", "body", "then", "elseif", "else");
    Supported("append_to_collection", ""; "-unique");
    Supported("append_to_collection argument", ""; "variable", "collection");
    Supported("add_to_collection", ""; "-unique");
    Supported("add_to_collection argument", ""; "collection1", "collection2");
    Supported("sizeof_collection argument", ""; "collection");

    Supported("list argument", ""; "args");

    Supported("set argument", ""; "name", "value");

    Supported("set_hierarchy_separator argument", ""; "separator");

    Supported("set_units", "";
        "-capacitance", "-resistance", "-time", "-voltage", "-current", "-power");
};

/// How the text of an option reads against the options of a command.
#[derive(Debug, PartialEq, Eq)]
pub enum Expanded {
    /// The text is an option of the command.
    Exact,
    /// The text is the start of exactly one option, which is given.
    Short(&'static str),
    /// The text is the start of several options.
    Ambiguous(Vec<&'static str>),
    /// No option of the command starts with the text.
    Unknown,
}

/// Reads `text` as an option of `context`: whole, or as the start of exactly one option.
#[must_use]
pub fn expand_option(context: &str, text: &str) -> Expanded {
    if find(context, text).is_some() {
        return Expanded::Exact;
    }
    let mut hits: Vec<&'static str> = CONSTRUCTS
        .iter()
        .filter(|c| c.context == context && c.name.starts_with(text) && c.name.starts_with('-'))
        .map(|c| c.name)
        .collect();
    hits.sort_unstable();
    hits.dedup();
    match hits.as_slice() {
        [] => Expanded::Unknown,
        [one] => Expanded::Short(one),
        _ => Expanded::Ambiguous(hits),
    }
}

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
        let known: BTreeSet<&str> = CONSTRUCTS
            .iter()
            .filter(|c| c.context == "top")
            .map(|c| c.name)
            .collect();
        for c in CONSTRUCTS.iter().filter(|c| c.context != "top") {
            let cmd = c.context.strip_suffix(" argument").unwrap_or(c.context);
            assert!(known.contains(cmd), "context {}", c.context);
        }
    }

    #[test]
    fn notes_name_no_issue() {
        let row = |n| find("top", n).unwrap();
        assert_eq!(row("set_timing_derate").support, Support::Error);
        assert!(!row("set_timing_derate").note.contains('#'));
        assert_eq!(row("set_propagated_clock").support, Support::Supported);
        assert_eq!(row("set_clock_transition").support, Support::Supported);
        assert_eq!(row("set_ideal_transition").support, Support::Warned);
        assert!(!row("set_ideal_transition").note.contains('#'));
        for cmd in ["foreach", "proc", "source"] {
            let row = find("top", cmd).unwrap();
            assert_eq!(row.support, Support::Error, "{cmd}");
            assert!(!row.note.contains('#'), "{cmd}");
        }
        assert_eq!(row("set_max_time_borrow").support, Support::Error);
        assert!(find("top", "no_such_command").is_none());
    }

    #[test]
    fn comment_is_ignored_on_constraint_commands() {
        for cmd in PARSED
            .iter()
            // SDC 2.2 gives these no `-comment`.
            .filter(|c| {
                !matches!(
                    **c,
                    "set_units"
                        | "current_design"
                        | "set_ideal_network"
                        | "set_propagated_clock"
                        | "set_case_analysis"
                        | "set_max_transition"
                        | "set_max_capacitance"
                        | "set_max_fanout"
                        | "set_sense"
                        | "set_disable_clock_gating_check"
                        | "set_dont_touch"
                        | "set_clock_transition"
                )
            })
        {
            let row = find(cmd, "-comment").unwrap_or_else(|| panic!("{cmd}"));
            assert_eq!(row.support, Support::Ignored, "{cmd}");
        }
    }

    use crate::model::{
        ClockSel, Cmd, EarlyLate, GroupKind, IoDir, LoadKind, MinMax, ObjSpec, PathClass, PathSpec,
        Query, QueryKind, RiseFall, SenseKind, SetupHold, SrcSpan, StartEnd, Unit,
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
            reg_rise_clocks: _,
            reg_fall_clocks: _,
            reg_result: _,
            filter: _,
            leaf: _,
            segments: _,
            of_objects: _,
            objects: _,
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
            QueryKind::Design => ("current_design", false),
            QueryKind::LibPin => ("load_of", false),
        };
        let mut rows = Vec::new();
        if get {
            rows.extend(args(cmd, &["patterns"]));
            rows.extend(opts(cmd, &["-regexp", "-nocase", "-hierarchical"]));
            match kind {
                QueryKind::Pins => rows.extend(opts(cmd, &["-filter", "-leaf", "-of_objects"])),
                QueryKind::Cells => rows.extend(opts(cmd, &["-filter", "-of_objects"])),
                QueryKind::Nets => rows.extend(opts(cmd, &["-segments", "-of_objects"])),
                _ => {}
            }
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
            Cmd::SetClockTransition {
                value: _,
                rf: _,
                mm: _,
                clocks: _,
            } => [
                opts("set_clock_transition", &["-rise", "-fall", "-min", "-max"]),
                args("set_clock_transition", &["transition", "clock_list"]),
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
                source_latency_included: _,
                network_latency_included: _,
                reference_pin: _,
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
                            "-reference_pin",
                            "-source_latency_included",
                            "-network_latency_included",
                        ],
                    ),
                    args(c, &["value", "objects"]),
                ]
                .concat()
            }
            // Not SDC commands: `timing.set_io_latency` and the declarations of the flow
            // (`io.read_sdc`) write them.
            Cmd::SetIoLatency { value: _, clock: _ }
            | Cmd::KnownMissing {
                pattern: _,
                reason: _,
            } => Vec::new(),
            Cmd::SetLoad {
                value: _,
                mm: _,
                kind: _,
                objects: _,
            }
            | Cmd::SetLoadOf {
                lib_pin: _,
                mm: _,
                kind: _,
                objects: _,
            } => [
                opts("set_load", &["-min", "-max", "-pin_load", "-wire_load"]),
                args("set_load", &["value", "objects"]),
            ]
            .concat(),
            Cmd::SetSense {
                kind: _,
                path: _,
                clocks: _,
                clock_leaf: _,
                pins: _,
            } => [
                opts(
                    "set_sense",
                    &[
                        "-type",
                        "-positive",
                        "-negative",
                        "-stop_propagation",
                        "-clocks",
                        "-clock_leaf",
                    ],
                ),
                args("set_sense", &["pin_list"]),
            ]
            .concat(),
            Cmd::SetDisableClockGatingCheck { objects: _ } => {
                args("set_disable_clock_gating_check", &["object_list"])
            }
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
            Cmd::SetCaseAnalysis {
                value: _,
                objects: _,
            } => args("set_case_analysis", &["value", "port_or_pin_list"]),
            Cmd::SetDontTouch {
                value: _,
                objects: _,
            } => args("set_dont_touch", &["object_list", "value"]),
            Cmd::SetPropagatedClock { objects: _ } => {
                args("set_propagated_clock", &["object_list"])
            }
            Cmd::SetIdealNetwork {
                no_propagate: _,
                objects: _,
            } => [
                opts("set_ideal_network", &["-no_propagate"]),
                args("set_ideal_network", &["object_list"]),
            ]
            .concat(),
            Cmd::SetMaxTransition {
                value: _,
                rf: _,
                path: _,
                objects: _,
            } => [
                opts(
                    "set_max_transition",
                    &["-clock_path", "-data_path", "-rise", "-fall"],
                ),
                args("set_max_transition", &["value", "object_list"]),
            ]
            .concat(),
            Cmd::SetMaxCapacitance {
                value: _,
                path: _,
                objects: _,
            } => [
                opts("set_max_capacitance", &["-clock_path", "-data_path"]),
                args("set_max_capacitance", &["value", "object_list"]),
            ]
            .concat(),
            Cmd::SetMaxFanout {
                value: _,
                objects: _,
            } => args("set_max_fanout", &["value", "object_list"]),
            Cmd::SetFalsePath { sh: _, rf: _, path } => {
                let PathSpec {
                    from: _,
                    to: _,
                    through: _,
                    through_rf: _,
                } = path;
                opts(
                    "set_false_path",
                    &[
                        "-setup",
                        "-hold",
                        "-rise_to",
                        "-fall_to",
                        "-from",
                        "-through",
                        "-rise_through",
                        "-fall_through",
                        "-to",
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
                    through_rf: _,
                } = path;
                [
                    opts(
                        "set_multicycle_path",
                        &[
                            "-setup",
                            "-hold",
                            "-rise_to",
                            "-fall_to",
                            "-start",
                            "-end",
                            "-from",
                            "-through",
                            "-rise_through",
                            "-fall_through",
                            "-to",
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
                    through_rf: _,
                } = path;
                [
                    opts(
                        "set_max_delay",
                        &[
                            "-rise_to",
                            "-fall_to",
                            "-from",
                            "-through",
                            "-rise_through",
                            "-fall_through",
                            "-to",
                        ],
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
            through_rf: Vec::new(),
        };
        let io = |dir| Cmd::SetIoDelay {
            dir,
            value: 0.0,
            clock: None,
            clock_fall: false,
            add_delay: false,
            source_latency_included: false,
            network_latency_included: false,
            reference_pin: None,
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
            Cmd::SetClockTransition {
                value: 0.0,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                clocks: o.clone(),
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
                ports: o.clone(),
            },
            Cmd::SetCaseAnalysis {
                value: false,
                objects: o.clone(),
            },
            Cmd::SetIdealNetwork {
                no_propagate: false,
                objects: o.clone(),
            },
            Cmd::SetPropagatedClock { objects: o.clone() },
            Cmd::SetMaxTransition {
                value: 0.0,
                rf: RiseFall::Both,
                path: PathClass::Both,
                objects: o.clone(),
            },
            Cmd::SetMaxCapacitance {
                value: 0.0,
                path: PathClass::Both,
                objects: o.clone(),
            },
            Cmd::SetMaxFanout {
                value: 0.0,
                objects: o,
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
            Cmd::SetSense {
                kind: SenseKind::Stop,
                path: PathClass::Both,
                clocks: Vec::new(),
                clock_leaf: false,
                pins: Vec::new(),
            },
            Cmd::SetDisableClockGatingCheck {
                objects: Vec::new(),
            },
            Cmd::SetDontTouch {
                value: true,
                objects: Vec::new(),
            },
            Cmd::SetLoadOf {
                lib_pin: String::new(),
                mm: MinMax::Both,
                kind: LoadKind::Total,
                objects: Vec::new(),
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
            QueryKind::Design,
            QueryKind::LibPin,
        ] {
            let q = Query {
                kind,
                patterns: Vec::new(),
                regexp: false,
                nocase: false,
                hierarchical: false,
                reg_clocks: Vec::new(),
                reg_rise_clocks: Vec::new(),
                reg_fall_clocks: Vec::new(),
                reg_result: None,
                filter: None,
                leaf: false,
                segments: false,
                of_objects: Vec::new(),
                objects: Vec::new(),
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
                .filter(|c| c.context == *q && c.support != Support::Error)
                .map(|c| c.name)
                .collect();
            let accepted: BTreeSet<&str> = candidates
                .iter()
                .copied()
                .filter(|opt| {
                    let src = format!("x [{q} {opt} v]");
                    let (_, d) = crate::eval::eval(src.as_bytes(), "t.sdc");
                    !d.iter()
                        .any(|d| matches!(d.code().as_str(), "SDC0006" | "SDC0002"))
                })
                .collect();
            assert_eq!(accepted, in_table, "{q}");
        }
    }

    #[test]
    fn query_error_rows_are_refused_with_their_note() {
        let queries: Vec<&str> = EVALUATED
            .iter()
            .copied()
            .filter(|n| !GENERAL.contains(n))
            .collect();
        let mut seen = 0;
        for c in CONSTRUCTS
            .iter()
            .filter(|c| c.support == Support::Error && queries.contains(&c.context))
        {
            let src = format!("x [{} {} v]", c.context, c.name);
            let (_, d) = crate::eval::eval(src.as_bytes(), "t.sdc");
            let got: Vec<(&str, &str)> = d
                .iter()
                .map(|d| (d.code().as_str(), d.message.as_str()))
                .collect();
            // The stray `v` of a query that takes no patterns may add a second diagnostic.
            assert!(!got.is_empty(), "{src}");
            assert_eq!(got[0].0, "SDC0002", "{src}: {got:?}");
            assert!(got[0].1.contains(c.note), "{src}: {}", got[0].1);
            seen += 1;
        }
        assert!(seen >= 10, "{seen}");
    }

    #[test]
    fn command_option_rows_decide_the_diagnostic() {
        // Each option of a command that is stored: an error row gives SDC0002, a supported or
        // ignored row is never reported as unknown.
        for cmd in PARSED {
            for c in CONSTRUCTS
                .iter()
                .filter(|c| c.context == *cmd && c.name.starts_with('-'))
            {
                let src = format!("{cmd} {} 1 x", c.name);
                let codes: Vec<String> = match crate::read(src.as_bytes(), "t.sdc") {
                    Ok((_, d)) | Err(d) => d.iter().map(|d| d.code().as_str().to_owned()).collect(),
                };
                assert!(!codes.iter().any(|c| c == "SDC0006"), "{src}: {codes:?}");
                if c.support == Support::Error {
                    assert!(codes.iter().any(|c| c == "SDC0002"), "{src}: {codes:?}");
                }
            }
        }
    }

    #[test]
    fn classes_follow_the_rule_of_the_design_page() {
        for c in CONSTRUCTS {
            match c.support {
                // A warning says what is not applied or not done, and names no issue.
                Support::Warned => assert!(
                    !c.note.contains('#') && !c.note.is_empty(),
                    "{} {}",
                    c.context,
                    c.name
                ),
                // A note is for what changes no result, adds pessimism or is not a timing check.
                Support::Ignored => assert!(
                    !["optimistic", "missed", "too low"]
                        .iter()
                        .any(|w| c.note.contains(w)),
                    "{} {}: {}",
                    c.context,
                    c.name,
                    c.note
                ),
                Support::Supported | Support::Error => {}
            }
        }
    }

    #[test]
    fn unsupported_commands_are_classified_not_unknown() {
        for (name, support) in [
            ("set_min_delay", Support::Error),
            ("set_wire_load_model", Support::Error),
            ("all_clocks", Support::Error),
            ("get_libs", Support::Error),
            ("set_disable_timing", Support::Error),
            ("set_max_area", Support::Ignored),
            ("set_clock_gating_check", Support::Warned),
            ("set_wire_load_mode", Support::Ignored),
        ] {
            assert_eq!(find("top", name).unwrap().support, support, "{name}");
        }
        // A query the reader does not have is an unsupported command, not a bracket error.
        let (_, d) = crate::eval::eval(b"x [get_libs a]", "t.sdc");
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].code().as_str(), "SDC0002");
        assert!(d[0].message.contains("library objects"), "{}", d[0].message);
    }
}
