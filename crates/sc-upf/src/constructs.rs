//! The construct table of the UPF reader and the inventory of the reference.
//!
//! The inventory (`data/upf-inventory.tsv`) lists the commands and options of IEEE Std
//! 1801-2018 (Clauses 6, 7 and 11.1, Annex D), one row each, with the clause and the printed
//! page. The context of a command is `command`; the context of an option is its command.
//! `cargo xtask coverage` checks the table against it and a test of this crate does the same.
//! A command or option the reader does not read yet is an `Error` row ([`crate::codes::UPF0009`]);
//! the task that reads it changes the row. The four commands of earlier UPF versions that the
//! standard does not define are `extra` rows with their own code ([`crate::codes::UPF0002`]).

use sc_api::construct_table;
use sc_api::coverage::Construct;

/// The versions of the reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["ieee1801-2018"];

/// How the reader treats each command and option.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("command", "gives `3.1`; an argument other than `3.1` is noted (UPF0003)";
        "upf_version");
    Supported("command", "recorded; a module other than the one of the design top instance is a warning (UPF0023)";
        "set_design_top");
    Supported("command", "`/`, `.`, `..` and instance names, checked against the design";
        "set_scope");
    Supported("command", "runs the file through the resolver of the caller, relative to the loading file";
        "load_upf");
    Supported("load_upf", "one file run in the scope of each instance, the scope restored after it, also after an error";
        "-scope");
    Error("load_upf", "the reader has no namespaces, so it cannot hide the variables and procedures of the caller (UPF0073)";
        "-hide_globals");
    Supported("load_upf", "`{name value}` items set as variables before the file runs";
        "-parameters");
    Error("command", "a command of an earlier UPF version that the standard does not define (UPF0002)";
        "set_isolation_control", "set_retention_control", "map_isolation_cell",
        "map_level_shifter_cell");
    Error("command", "not read yet (UPF0009)";
        "add_parameter", "add_port_state", "add_power_state", "add_pst_state",
        "add_state_transition", "add_supply_state", "apply_power_model",
        "associate_supply_set", "begin_power_model", "bind_checker", "connect_logic_net",
        "connect_supply_net", "connect_supply_set", "create_composite_domain",
        "create_hdl2upf_vct", "create_logic_net", "create_logic_port", "create_power_domain",
        "create_power_state_group", "create_power_switch", "create_pst", "create_supply_net",
        "create_supply_port", "create_supply_set", "create_upf2hdl_vct", "define_power_model",
        "describe_state_transition", "end_power_model", "find_objects",
        "load_simstate_behavior", "load_upf_protected", "map_power_switch",
        "map_repeater_cell", "map_retention_cell", "name_format", "save_upf", "set_correlated",
        "set_design_attributes", "set_domain_supply_net", "set_equivalent", "set_isolation",
        "set_level_shifter", "set_partial_on_translation", "set_port_attributes",
        "set_repeater", "set_retention", "set_retention_elements", "set_simstate_behavior",
        "set_variation", "sim_assertion_control", "sim_corruption_control",
        "sim_replay_control", "use_interface_cell", "define_always_on_cell",
        "define_diode_clamp", "define_isolation_cell", "define_level_shifter_cell",
        "define_power_switch_cell", "define_retention_cell", "upf_query_object_properties",
        "upf_query_object_type", "upf_object_in_class", "upf_query_object_pathname", "query_upf");
    Error("add_parameter", "not read yet (UPF0009)";
        "-type", "-default", "-description");
    Error("add_port_state", "not read yet (UPF0009)";
        "-state");
    Error("add_power_state", "not read yet (UPF0009)";
        "-supply", "-domain", "-group", "-model", "-instance", "-update", "-state",
        "-logic_expr", "-supply_expr", "-power_expr", "-simstate", "-legal", "-illegal",
        "-complete");
    Error("add_pst_state", "not read yet (UPF0009)";
        "-state", "-pst");
    Error("add_state_transition", "not read yet (UPF0009)";
        "-supply", "-domain", "-group", "-model", "-instance", "-update", "-transition",
        "-from", "-paired", "-legal", "-illegal", "-complete", "-to");
    Error("add_supply_state", "not read yet (UPF0009)";
        "-state");
    Error("apply_power_model", "not read yet (UPF0009)";
        "-elements", "-supply_map", "-port_map", "-parameters");
    Error("associate_supply_set", "not read yet (UPF0009)";
        "-handle");
    Error("begin_power_model", "not read yet (UPF0009)";
        "-for");
    Error("bind_checker", "not read yet (UPF0009)";
        "-module", "-elements", "-bind_to", "-arch", "-ports", "-parameters");
    Error("connect_logic_net", "not read yet (UPF0009)";
        "-reconnect", "-ports");
    Error("connect_supply_net", "not read yet (UPF0009)";
        "-elements", "-ports", "-pg_type", "-vct", "-cells", "-domain");
    Error("connect_supply_set", "not read yet (UPF0009)";
        "-connect", "-elements", "-exclude_elements", "-transitive");
    Error("create_composite_domain", "not read yet (UPF0009)";
        "-subdomains", "-supply", "-update");
    Error("create_hdl2upf_vct", "not read yet (UPF0009)";
        "-table", "-hdl_type");
    Error("create_logic_port", "not read yet (UPF0009)";
        "-direction");
    Error("create_power_domain", "not read yet (UPF0009)";
        "-atomic", "-elements", "-subdomains", "-exclude_elements", "-supply",
        "-available_supplies", "-boundary_supplies", "-define_func_type", "-update");
    Error("create_power_switch", "not read yet (UPF0009)";
        "-switch_type", "-output_supply_port", "-input_supply_port", "-control_port",
        "-on_state", "-off_state", "-supply_set", "-on_partial_state", "-ack_port",
        "-ack_delay", "-error_state", "-domain", "-instances", "-update");
    Error("create_pst", "not read yet (UPF0009)";
        "-supplies");
    Error("create_supply_net", "not read yet (UPF0009)";
        "-domain", "-reuse", "-resolve");
    Error("create_supply_port", "not read yet (UPF0009)";
        "-domain", "-direction");
    Error("create_supply_set", "not read yet (UPF0009)";
        "-function", "-update");
    Error("create_upf2hdl_vct", "not read yet (UPF0009)";
        "-table", "-hdl_type");
    Error("define_power_model", "not read yet (UPF0009)";
        "-for");
    Error("find_objects", "not read yet (UPF0009)";
        "-pattern", "-object_type", "-direction", "-transitive", "-regexp", "-exact",
        "-ignore_case", "-non_leaf", "-leaf_only", "-traverse_macros");
    Error("load_simstate_behavior", "not read yet (UPF0009)";
        "-file");
    Error("map_power_switch", "not read yet (UPF0009)";
        "-port_map", "-lib_cells");
    Error("map_repeater_cell", "not read yet (UPF0009)";
        "-domain", "-elements", "-exclude_elements", "-lib_cells");
    Error("map_retention_cell", "not read yet (UPF0009)";
        "-domain", "-elements", "-exclude_elements", "-lib_cells", "-lib_cell_type",
        "-lib_model_name", "-port_map");
    Error("name_format", "not read yet (UPF0009)";
        "-isolation_prefix", "-isolation_suffix", "-level_shift_prefix", "-level_shift_suffix",
        "-implicit_supply_suffix", "-implicit_logic_prefix", "-implicit_logic_suffix");
    Error("save_upf", "not read yet (UPF0009)";
        "-scope");
    Error("set_correlated", "not read yet (UPF0009)";
        "-nets", "-sets");
    Error("set_design_attributes", "not read yet (UPF0009)";
        "-models", "-elements", "-exclude_elements", "-attribute", "-is_soft_macro",
        "-is_hard_macro", "-is_power_aware_model", "-switch_cell_type");
    Error("set_domain_supply_net", "not read yet (UPF0009)";
        "-primary_ground_net", "-primary_power_net");
    Error("set_equivalent", "not read yet (UPF0009)";
        "-function_only", "-interchangeable", "-nets", "-sets");
    Error("set_isolation", "not read yet (UPF0009)";
        "-domain", "-elements", "-exclude_elements", "-source", "-sink", "-diff_supply_only",
        "-use_functional_equivalence", "-applies_to", "-applies_to_boundary",
        "-applies_to_clamp", "-applies_to_sink_off_clamp", "-applies_to_source_off_clamp",
        "-no_isolation", "-force_isolation", "-location", "-clamp_value", "-isolation_signal",
        "-isolation_sense", "-isolation_supply", "-name_prefix", "-name_suffix", "-instance",
        "-update", "-isolation_power_net", "-isolation_ground_net", "-use_equivalence");
    Error("set_level_shifter", "not read yet (UPF0009)";
        "-domain", "-elements", "-exclude_elements", "-source", "-sink",
        "-use_functional_equivalence", "-applies_to", "-applies_to_boundary", "-rule",
        "-threshold", "-no_shift", "-force_shift", "-location", "-input_supply",
        "-output_supply", "-internal_supply", "-name_prefix", "-name_suffix", "-instance",
        "-update", "-use_equivalence");
    Error("set_port_attributes", "not read yet (UPF0009)";
        "-model", "-elements", "-exclude_elements", "-ports", "-exclude_ports", "-applies_to",
        "-attribute", "-clamp_value", "-sink_off_clamp", "-source_off_clamp", "-driver_supply",
        "-receiver_supply", "-literal_supply", "-pg_type", "-related_power_port",
        "-related_ground_port", "-related_bias_ports", "-feedthrough", "-unconnected",
        "-is_analog", "-is_isolated");
    Error("set_repeater", "not read yet (UPF0009)";
        "-domain", "-elements", "-exclude_elements", "-source", "-sink",
        "-use_functional_equivalence", "-applies_to", "-applies_to_boundary",
        "-repeater_supply", "-name_prefix", "-name_suffix", "-instance", "-update",
        "-use_equivalence");
    Error("set_retention", "not read yet (UPF0009)";
        "-domain", "-elements", "-exclude_elements", "-retention_supply", "-no_retention",
        "-save_signal", "-restore_signal", "-save_condition", "-restore_condition",
        "-retention_condition", "-use_retention_as_primary", "-parameters", "-instance",
        "-update", "-retention_power_net", "-retention_ground_net");
    Error("set_retention_elements", "not read yet (UPF0009)";
        "-elements", "-applies_to", "-exclude_elements", "-retention_purpose", "-transitive");
    Error("set_simstate_behavior", "not read yet (UPF0009)";
        "-lib", "-models", "-elements", "-exclude_elements");
    Error("set_variation", "not read yet (UPF0009)";
        "-range", "-supply");
    Error("sim_assertion_control", "not read yet (UPF0009)";
        "-elements", "-exclude_elements", "-model", "-controlling_domain", "-control_expr",
        "-type", "-transitive", "-domain");
    Error("sim_corruption_control", "not read yet (UPF0009)";
        "-type", "-elements", "-exclude_elements", "-model", "-domain", "-transitive");
    Error("sim_replay_control", "not read yet (UPF0009)";
        "-elements", "-exclude_elements", "-model", "-controlling_domain", "-transitive",
        "-domain");
    Error("use_interface_cell", "not read yet (UPF0009)";
        "-strategy", "-domain", "-lib_cells", "-port_map", "-elements", "-exclude_elements",
        "-applies_to_clamp", "-update_any", "-force_function", "-inverter_supply_set");
    Error("define_always_on_cell", "not read yet (UPF0009)";
        "-cells", "-power", "-ground", "-power_switchable", "-ground_switchable",
        "-isolated_pins", "-enable");
    Error("define_diode_clamp", "not read yet (UPF0009)";
        "-cells", "-type", "-power", "-ground", "-data_pins");
    Error("define_isolation_cell", "not read yet (UPF0009)";
        "-cells", "-power", "-ground", "-enable", "-clamp_cell", "-pin_groups", "-no_enable",
        "-always_on_pins", "-aux_enables", "-power_switchable", "-ground_switchable",
        "-valid_location", "-non_dedicated");
    Error("define_level_shifter_cell", "not read yet (UPF0009)";
        "-cells", "-input_voltage_range", "-output_voltage_range",
        "-ground_input_voltage_range", "-ground_output_voltage_range", "-direction",
        "-input_power_pin", "-output_power_pin", "-input_ground_pin", "-output_ground_pin",
        "-ground", "-power", "-enable", "-pin_groups", "-valid_location", "-bypass_enable",
        "-multi_stage");
    Error("define_power_switch_cell", "not read yet (UPF0009)";
        "-cells", "-type", "-stage_1_enable", "-stage_1_output", "-power_switchable",
        "-ground_switchable", "-stage_2_enable", "-stage_2_output", "-always_on_pins",
        "-gate_bias_pin", "-power", "-ground");
    Error("define_retention_cell", "not read yet (UPF0009)";
        "-cells", "-power", "-ground", "-cell_type", "-always_on_pins", "-restore_function",
        "-save_function", "-restore_check", "-save_check", "-retention_check", "-hold_check",
        "-always_on_components", "-power_switchable", "-ground_switchable");
    Error("upf_query_object_properties", "not read yet (UPF0009)";
        "-property");
    Error("upf_object_in_class", "not read yet (UPF0009)";
        "-class");
    Error("upf_query_object_pathname", "not read yet (UPF0009)";
        "-relative_to");
    Error("query_upf", "not read yet (UPF0009)";
        "-pattern", "-object_type", "-inst_type", "-direction", "-transitive", "-regexp",
        "-exact", "-ignore_case", "-non_leaf", "-leaf_only");
};

/// The inventory of the reference, one command or option per line.
pub const INVENTORY: &str = include_str!("../data/upf-inventory.tsv");
