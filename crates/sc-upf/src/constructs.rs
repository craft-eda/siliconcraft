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
    Supported("command", "a supply port in the current scope; the name is checked against the earlier ports, nets and sets";
        "create_supply_port");
    Supported("create_supply_port", "a domain made earlier; the port is made in the scope of the domain";
        "-domain");
    Supported("create_supply_port", "`in`, `out` or `inout`; the default is `in` (6.25)";
        "-direction");
    Supported("command", "a supply net in the current scope";
        "create_supply_net");
    Supported("create_supply_net", "a domain made earlier; the net is made in the scope of the domain";
        "-domain");
    Supported("create_supply_net", "needs `-domain` and an earlier net of another domain";
        "-reuse");
    Supported("create_supply_net", "`unresolved` (the default), `one_hot`, `parallel`, `parallel_one_hot` or a function name";
        "-resolve");
    Supported("command", "a supply set, or a refinement of one or of a handle (5.10)";
        "create_supply_set");
    Supported("create_supply_set", "a function of the standard and the net, port or handle that provides it; repeatable";
        "-function");
    Supported("create_supply_set", "refines an earlier set or a handle; the first command with it and a later one without it are errors";
        "-update");
    Supported("command", "kept as an association of sets, resolved with the domains";
        "associate_supply_set");
    Supported("associate_supply_set", "a supply set handle; a handle of a strategy or a switch takes one set";
        "-handle");
    Supported("command", "kept as a candidate connection of a net";
        "connect_supply_net");
    Supported("connect_supply_net", "kept as written, checked against the design";
        "-elements", "-ports");
    Supported("connect_supply_net", "the pg_types of the pins to connect; repeatable";
        "-pg_type");
    Supported("connect_supply_net", "the name of the conversion table, kept; the table is not checked";
        "-vct");
    Supported("connect_supply_net", "the library cells, kept as written";
        "-cells");
    Supported("connect_supply_net", "a domain made earlier";
        "-domain");
    Supported("command", "kept as a candidate connection of a supply set";
        "connect_supply_set");
    Supported("connect_supply_set", "a function and its pg_types; repeatable and additive";
        "-connect");
    Supported("connect_supply_set", "element lists, kept as written; absent and empty differ";
        "-elements", "-exclude_elements");
    Supported("connect_supply_set", "TRUE or FALSE, TRUE without a value; the default is TRUE";
        "-transitive");
    Supported("command", "kept as an equivalence of supply ports, nets or sets";
        "set_equivalent");
    Supported("set_equivalent", "functional equivalence only";
        "-function_only");
    Supported("set_equivalent", "TRUE or FALSE; only `-function_only` gives it a meaning (UPF0040)";
        "-interchangeable");
    Supported("set_equivalent", "two or more names; `-nets` and `-sets` exclude each other";
        "-nets", "-sets");
    Supported("command", "kept as groups of correlated supplies";
        "set_correlated");
    Supported("set_correlated", "a list of sublists of two or more names; `-nets` and `-sets` exclude each other";
        "-nets", "-sets");
    Supported("command", "kept as a variation range of supplies";
        "set_variation");
    Supported("set_variation", "the supplies and the low and high factors";
        "-supply", "-range");
    Supported("command", "named states of a supply port, net or set function";
        "add_supply_state");
    Supported("add_supply_state", "`off`, a voltage, or a net state and a voltage; repeatable";
        "-state");
    Supported("command", "legacy; read as add_supply_state with a note (UPF0038)";
        "add_port_state");
    Supported("add_port_state", "also `min max` and `min nom max` (D.2.3.2); repeatable";
        "-state");
    Supported("command", "legacy; read as create_supply_set and associate_supply_set -handle, with a note (UPF0038)";
        "set_domain_supply_net");
    Supported("set_domain_supply_net", "the power net of the primary supply set of the domain";
        "-primary_power_net");
    Supported("set_domain_supply_net", "the ground net of the primary supply set of the domain";
        "-primary_ground_net");
    Supported("command", "a power domain in the current scope; element lists are kept as the roots named, `{}` and no list differ (5.9.1 i, m)";
        "create_power_domain");
    Supported("create_power_domain", "kept; atomic domains are checked after the files (6.20, UPF0047)";
        "-atomic");
    Supported("create_power_domain", "rooted instances of the design or `.`; each is checked against the design";
        "-elements", "-exclude_elements");
    Supported("create_power_domain", "domains made earlier; with `-elements` it is an error";
        "-subdomains");
    Supported("create_power_domain", "a handle and an optional supply set; the set is made earlier";
        "-supply");
    Supported("create_power_domain", "supply sets; needs the base command to give it (UPF0049); `{}` differs from no list";
        "-available_supplies", "-boundary_supplies");
    Supported("create_power_domain", "a function and its pg_types, kept as written";
        "-define_func_type");
    Supported("create_power_domain", "adds to a domain made earlier; the lists add up";
        "-update");
    Supported("command", "a composite domain; the same as `create_power_domain -subdomains`";
        "create_composite_domain");
    Supported("create_composite_domain", "domains made earlier";
        "-subdomains");
    Supported("create_composite_domain", "the primary handle and an optional supply set";
        "-supply");
    Supported("create_composite_domain", "adds to a composite domain made earlier";
        "-update");
    Supported("command", "a logic port in the current scope; a port of that name is not made again";
        "create_logic_port");
    Supported("create_logic_port", "`in`, `out` or `inout`; the default is `in` (6.19); another direction than an existing port is an error";
        "-direction");
    Supported("command", "a logic net in the current scope, or the one that is there";
        "create_logic_net");
    Supported("command", "connects a logic net to ports of the scope and pins of instances below it; pins of leaf cells are not checked";
        "connect_logic_net");
    Supported("connect_logic_net", "the ports; one port on two nets is an error (6.13 e)";
        "-ports");
    Supported("connect_logic_net", "kept";
        "-reconnect");
    Supported("command", "searches the objects the file made and the design, by one sorted index per scope; the command is not recorded";
        "find_objects");
    Supported("find_objects", "a glob pattern, a regular expression with `-regexp` (syntax of the `regex` crate, which differs from Tcl in places) or a name with `-exact`; the unanchored regular expression follows Tcl";
        "-pattern", "-regexp", "-exact");
    Supported("find_objects", "model, inst, port, supply_port, net or process; supply ports of leaf cells come from the library; supply nets are not found";
        "-object_type");
    Supported("find_objects", "the direction of ports and supply ports; the library supply ports have none";
        "-direction");
    Supported("find_objects", "searches the scope and below, stops at leaf cells and macros";
        "-transitive");
    Supported("find_objects", "case-insensitive names";
        "-ignore_case");
    Supported("find_objects", "leaf cells are instances that are no scope, or marked as macros by `UPF_is_soft_macro` or `UPF_is_hard_macro` in the attributes of the design";
        "-non_leaf", "-leaf_only");
    Supported("find_objects", "goes through macros; implies `-transitive`";
        "-traverse_macros");
    Supported("command", "power states of a supply set, domain, group, model or instance; the kind comes from the option or the object (UPF0058); `-update` follows 5.10";
        "add_power_state");
    Supported("add_power_state", "the kind of the object; one at most (UPF0034)";
        "-supply", "-domain", "-group", "-model", "-instance");
    Supported("add_power_state", "refines the states of the object in the same scope (5.10)";
        "-update", "-complete");
    Supported("add_power_state", "a state, possibly hierarchical (`A.S`); repeatable";
        "-state");
    Supported("add_power_state", "inside `-state`: the expression is parsed with rooted names (UPF0056, UPF0057); checked against 6.5.6 for what the file made (UPF0060, UPF0061)";
        "-logic_expr");
    Supported("add_power_state", "inside `-state`: supply sets only (UPF0059)";
        "-supply_expr", "-simstate");
    Supported("add_power_state", "inside `-state`: domains, groups and models, in a power model only (UPF0059, UPF0068)";
        "-power_expr");
    Supported("add_power_state", "inside `-state`: legality, the default is `-legal`; they exclude each other (UPF0034)";
        "-legal", "-illegal");
    Supported("command", "named transitions between the power states of an object; `-update` follows 5.10";
        "add_state_transition");
    Supported("add_state_transition", "the kind of the object; one at most (UPF0034)";
        "-supply", "-domain", "-group", "-model", "-instance");
    Supported("add_state_transition", "refines the transitions of the object in the same scope (5.10)";
        "-update", "-complete");
    Supported("add_state_transition", "a named transition; repeatable";
        "-transition");
    Supported("add_state_transition", "inside `-transition`: `-from` and `-to` come together, a `{}` list is all legal states; the states are checked (UPF0065, UPF0066, UPF0067)";
        "-from", "-to", "-paired");
    Supported("add_state_transition", "inside `-transition`: legality, the default is `-legal`";
        "-legal", "-illegal");
    Supported("command", "a power state group in the current scope; the name is checked against the objects of the scope (UPF0069)";
        "create_power_state_group");
    Supported("command", "legacy; kept as its own record of the table, with a note (UPF0079)";
        "create_pst");
    Supported("create_pst", "the supply ports and nets of the table; each is checked";
        "-supplies");
    Supported("command", "legacy; the state is added to the record of the table, with a note (UPF0079)";
        "add_pst_state");
    Supported("add_pst_state", "a PST made by `create_pst` and one state name or `*` per supply";
        "-pst", "-state");
    Supported("command", "deprecated; read as add_state_transition with a note (UPF0038)";
        "describe_state_transition");
    Supported("describe_state_transition", "the object with power states; the kind comes from the name";
        "-object");
    Supported("describe_state_transition", "as in add_state_transition";
        "-from", "-to", "-paired", "-legal", "-illegal");
    Error("command", "a command of an earlier UPF version that the standard does not define (UPF0002)";
        "set_isolation_control", "set_retention_control", "map_isolation_cell",
        "map_level_shifter_cell");
    Error("command", "not read yet (UPF0009)";
        "add_parameter", "apply_power_model",
        "begin_power_model", "bind_checker", "create_hdl2upf_vct", "create_power_switch", "create_upf2hdl_vct", "define_power_model",
        "end_power_model", "load_simstate_behavior", "load_upf_protected", "map_power_switch",
        "map_repeater_cell", "map_retention_cell", "name_format", "save_upf", "set_design_attributes", "set_isolation",
        "set_level_shifter", "set_partial_on_translation", "set_port_attributes",
        "set_repeater", "set_retention", "set_retention_elements", "set_simstate_behavior",
        "sim_assertion_control", "sim_corruption_control",
        "sim_replay_control", "use_interface_cell", "define_always_on_cell",
        "define_diode_clamp", "define_isolation_cell", "define_level_shifter_cell",
        "define_power_switch_cell", "define_retention_cell", "upf_query_object_properties",
        "upf_query_object_type", "upf_object_in_class", "upf_query_object_pathname", "query_upf");
    Error("add_parameter", "not read yet (UPF0009)";
        "-type", "-default", "-description");
    Error("apply_power_model", "not read yet (UPF0009)";
        "-elements", "-supply_map", "-port_map", "-parameters");
    Error("begin_power_model", "not read yet (UPF0009)";
        "-for");
    Error("bind_checker", "not read yet (UPF0009)";
        "-module", "-elements", "-bind_to", "-arch", "-ports", "-parameters");
    Error("create_hdl2upf_vct", "not read yet (UPF0009)";
        "-table", "-hdl_type");
    Error("create_power_switch", "not read yet (UPF0009)";
        "-switch_type", "-output_supply_port", "-input_supply_port", "-control_port",
        "-on_state", "-off_state", "-supply_set", "-on_partial_state", "-ack_port",
        "-ack_delay", "-error_state", "-domain", "-instances", "-update");
    Error("create_upf2hdl_vct", "not read yet (UPF0009)";
        "-table", "-hdl_type");
    Error("define_power_model", "not read yet (UPF0009)";
        "-for");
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
    Error("set_design_attributes", "not read yet (UPF0009)";
        "-models", "-elements", "-exclude_elements", "-attribute", "-is_soft_macro",
        "-is_hard_macro", "-is_power_aware_model", "-switch_cell_type");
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
