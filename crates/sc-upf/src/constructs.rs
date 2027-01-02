//! The construct table of the UPF reader and the inventory of the reference.
//!
//! The inventory (`data/upf-inventory.tsv`) lists the commands and options of IEEE Std
//! 1801-2018 (Clauses 6, 7 and 11.1, Annex D), one row each, with the clause and the printed
//! page. The context of a command is `command`; the context of an option is its command.
//! `cargo xtask coverage` checks the table against it and a test of this crate does the same.
//! A command or option the reader does not read yet is an `Error` row ([`crate::codes::UPF0009`]);
//! the task that reads it changes the row. The four commands of earlier UPF versions that the
//! standard does not define are `extra` rows with their own code ([`crate::codes::UPF0002`]).

use craft_api::construct_table;
use craft_api::coverage::Construct;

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
    Supported("command", "a switch made in the current scope with its ports; the rules of 6.22 on the type; `-update` adds `-instances` only";
        "create_power_switch");
    Supported("create_power_switch", "`coarse_grain` (the default), `fine_grain` or `both`";
        "-switch_type");
    Supported("create_power_switch", "ports with their nets, checked against the supply objects and logic nets; the ports are made at once";
        "-output_supply_port", "-input_supply_port", "-control_port", "-ack_port", "-ack_delay");
    Supported("create_power_switch", "states with Boolean expressions, parsed with the names rooted in the scope of the switch; one name space; one off state (UPF0124)";
        "-on_state", "-off_state", "-on_partial_state", "-error_state");
    Supported("create_power_switch", "a supply set made earlier and a power domain, whose scope holds the switch";
        "-supply_set", "-domain");
    Supported("create_power_switch", "instances of the design; with `-update` the only option allowed (UPF0125)";
        "-instances", "-update");
    Supported("command", "kept; the switches have to be made earlier (UPF0126) and the switch side of a pair has to be a port of each (UPF0127)";
        "map_power_switch");
    Supported("map_power_switch", "library cell names and port pairs, not checked against the library";
        "-lib_cells", "-port_map");
    Supported("command", "attributes of models or instances, kept; a macro mark is seen by the leaf test of `find_objects` at once";
        "set_design_attributes");
    Supported("set_design_attributes", "models as written (`.` is the module of the current scope) or instances, processes and signals; exclusive; absent and empty differ";
        "-models", "-elements", "-exclude_elements");
    Supported("set_design_attributes", "pairs and the options that are equivalent to a predefined attribute, kept as that attribute";
        "-attribute", "-is_soft_macro", "-is_hard_macro", "-is_power_aware_model", "-switch_cell_type");
    Supported("command", "attributes of ports of models or instances, kept with the class of precedence of 5.7.7";
        "set_port_attributes");
    Supported("set_port_attributes", "a model as written (`.` is the module of the current scope) or instances; ports by simple names with `-model`, else rooted names";
        "-model", "-elements", "-exclude_elements", "-ports", "-exclude_ports");
    Supported("set_port_attributes", "`inputs`, `outputs`, `inouts` or a list of them";
        "-applies_to");
    Supported("set_port_attributes", "pairs and the options that are equivalent to a predefined attribute, kept as that attribute; supply set references are checked";
        "-attribute", "-clamp_value", "-sink_off_clamp", "-source_off_clamp", "-driver_supply",
        "-receiver_supply", "-literal_supply", "-pg_type", "-related_power_port",
        "-related_ground_port", "-related_bias_ports", "-feedthrough", "-unconnected",
        "-is_analog", "-is_isolated");
    Supported("command", "the commands of the model are kept as text and run by `apply_power_model`";
        "define_power_model");
    Supported("define_power_model", "the models the power model is for";
        "-for");
    Supported("command", "legacy; read as `define_power_model` with a note (UPF0038); the commands up to `end_power_model` of the same file are collected";
        "begin_power_model", "end_power_model");
    Supported("begin_power_model", "the models the power model is for";
        "-for");
    Supported("command", "runs the commands of the model in the scope of each instance, with the design top instance and module of that instance; the maps are checked";
        "apply_power_model");
    Supported("apply_power_model", "instances of the models of the power model; without it, the instances of those models below the current scope";
        "-elements");
    Supported("apply_power_model", "pairs, checked and kept as written";
        "-supply_map", "-port_map");
    Supported("apply_power_model", "pairs; each name has to be a parameter that the model defines with `add_parameter` (UPF0133)";
        "-parameters");
    Supported("command", "a parameter of the power model that runs; a Tcl parameter is a variable with the default or the `-parameters` value";
        "add_parameter");
    Supported("add_parameter", "`buildtime`, `runtime` or `rate`; a default is needed (UPF0035); a description";
        "-type", "-default", "-description");
    Supported("command", "deprecated; read as `load_upf` with a note (UPF0038)";
        "load_upf_protected");
    Supported("load_upf_protected", "as the options of `load_upf`; `-params` is `-parameters`; `-hide_globals` is an error (UPF0073)";
        "-hide_globals", "-scope", "-params");
    Supported("command", "queries over the model built so far (11.1); the first one starts phase 5, where only the commands of 11.1.1 run (UPF0144)";
        "upf_query_object_properties", "upf_query_object_type", "upf_object_in_class",
        "upf_query_object_pathname", "query_upf");
    Supported("upf_query_object_properties", "the properties the reader has for the class of the object (UPF0142)";
        "-property");
    Supported("upf_object_in_class", "a class of 10.6 (UPF0143)";
        "-class");
    Supported("upf_query_object_pathname", "an ancestor handle";
        "-relative_to");
    Supported("query_upf", "the objects of the design and of the file, in a scope or the extent of a domain";
        "-pattern", "-object_type", "-inst_type", "-direction", "-transitive", "-regexp",
        "-exact", "-ignore_case", "-non_leaf", "-leaf_only");
    Ignored("command", "controls a simulator (Clause 9), ignored with a note (UPF0139); the options are not read";
        "bind_checker", "create_hdl2upf_vct", "create_upf2hdl_vct", "load_simstate_behavior",
        "set_simstate_behavior", "sim_assertion_control", "sim_corruption_control",
        "sim_replay_control");
    Ignored("bind_checker", "the command is ignored";
        "-module", "-elements", "-bind_to", "-arch", "-ports", "-parameters");
    Ignored("create_hdl2upf_vct", "the command is ignored";
        "-table", "-hdl_type");
    Ignored("create_upf2hdl_vct", "the command is ignored";
        "-table", "-hdl_type");
    Ignored("load_simstate_behavior", "the command is ignored";
        "-file");
    Ignored("set_simstate_behavior", "the command is ignored";
        "-lib", "-models", "-elements", "-exclude_elements");
    Ignored("sim_assertion_control", "the command is ignored";
        "-elements", "-exclude_elements", "-model", "-controlling_domain", "-control_expr",
        "-type", "-transitive", "-domain");
    Ignored("sim_corruption_control", "the command is ignored";
        "-type", "-elements", "-exclude_elements", "-model", "-domain", "-transitive");
    Ignored("sim_replay_control", "the command is ignored";
        "-elements", "-exclude_elements", "-model", "-controlling_domain", "-transitive",
        "-domain");
    Ignored("command", "writes a file, which the reader never does; ignored with a note (UPF0140)";
        "save_upf");
    Ignored("save_upf", "the command is ignored";
        "-scope");
    // Task 6a
    Supported("command", "a candidate isolation strategy with the granularity class of each element; the filters and the precedence are applied with the connectivity of the design, later";
        "set_isolation");
    Supported("set_isolation", "a power domain made earlier; also needed with `-update`";
        "-domain");
    Supported("set_isolation", "element lists of instances and ports, kept as roots with their class (part, whole port, instance); absent and empty differ; additive with `-update`";
        "-elements", "-exclude_elements");
    Supported("set_isolation", "a power domain (its primary supply set) or a supply set, kept as written";
        "-source", "-sink");
    Supported("set_isolation", "TRUE or FALSE, TRUE without a value; the defaults are TRUE";
        "-diff_supply_only", "-use_functional_equivalence");
    Supported("set_isolation", "filters, kept as written: direction, boundary and clamp value requirements";
        "-applies_to", "-applies_to_boundary", "-applies_to_clamp", "-applies_to_sink_off_clamp",
        "-applies_to_source_off_clamp");
    Supported("set_isolation", "kept; with `-no_isolation` the options of 6.45 that it excludes are an error (UPF0111)";
        "-no_isolation", "-force_isolation");
    Supported("set_isolation", "`self` (the default), `other`, `parent` or `fanout`";
        "-location");
    Supported("set_isolation", "one value or a list; the lists of these options have the same length (UPF0101)";
        "-clamp_value", "-isolation_signal", "-isolation_sense", "-isolation_supply");
    Supported("set_isolation", "kept as written";
        "-name_prefix", "-name_suffix");
    Supported("set_isolation", "pairs of an instance and a port; the instance has to be in the design; the empty string is kept (8.3.4)";
        "-instance");
    Supported("set_isolation", "refines the strategy of the same name in the same domain, from any scope (5.10)";
        "-update");
    Supported("set_isolation", "legacy; read as `-isolation_supply` with a supply set of the two nets, with a note (UPF0100)";
        "-isolation_power_net", "-isolation_ground_net");
    Supported("set_isolation", "deprecated; read as `-use_functional_equivalence`, with a note (UPF0100)";
        "-use_equivalence");
    Supported("command", "a candidate level-shifter strategy, kept like an isolation strategy";
        "set_level_shifter");
    Supported("set_level_shifter", "a power domain made earlier; also needed with `-update`";
        "-domain");
    Supported("set_level_shifter", "element lists, kept as roots with their class; absent and empty differ";
        "-elements", "-exclude_elements");
    Supported("set_level_shifter", "a power domain or a supply set, kept as written";
        "-source", "-sink");
    Supported("set_level_shifter", "TRUE or FALSE, TRUE without a value";
        "-use_functional_equivalence");
    Supported("set_level_shifter", "filters, kept as written";
        "-applies_to", "-applies_to_boundary", "-rule", "-threshold");
    Supported("set_level_shifter", "kept; with `-no_shift` the options of 6.46 that it excludes are an error (UPF0111)";
        "-no_shift", "-force_shift");
    Supported("set_level_shifter", "`self` (the default), `other`, `parent` or `fanout`";
        "-location");
    Supported("set_level_shifter", "supply sets, kept as written";
        "-input_supply", "-output_supply", "-internal_supply");
    Supported("set_level_shifter", "kept as written";
        "-name_prefix", "-name_suffix");
    Supported("set_level_shifter", "pairs of an instance and a port; the empty string is kept (8.3.4)";
        "-instance");
    Supported("set_level_shifter", "refines the strategy of the same name in the same domain, from any scope (5.10)";
        "-update");
    Supported("set_level_shifter", "deprecated; read as `-use_functional_equivalence`, with a note (UPF0100)";
        "-use_equivalence");
    Supported("command", "a candidate repeater strategy, kept like an isolation strategy";
        "set_repeater");
    Supported("set_repeater", "a power domain made earlier; also needed with `-update`";
        "-domain");
    Supported("set_repeater", "element lists, kept as roots with their class; absent and empty differ";
        "-elements", "-exclude_elements");
    Supported("set_repeater", "a power domain or a supply set, kept as written";
        "-source", "-sink");
    Supported("set_repeater", "TRUE or FALSE, TRUE without a value";
        "-use_functional_equivalence");
    Supported("set_repeater", "filters, kept as written";
        "-applies_to", "-applies_to_boundary");
    Supported("set_repeater", "the supply set that powers the buffer";
        "-repeater_supply");
    Supported("set_repeater", "kept as written";
        "-name_prefix", "-name_suffix");
    Supported("set_repeater", "pairs of an instance and a port; the empty string is kept (8.3.4)";
        "-instance");
    Supported("set_repeater", "refines the strategy of the same name in the same domain, from any scope (5.10)";
        "-update");
    Supported("set_repeater", "deprecated; read as `-use_functional_equivalence`, with a note (UPF0100)";
        "-use_equivalence");
    Supported("command", "a candidate retention strategy; elements are instances, processes, signals or names of `set_retention_elements` lists, each with its class (5.7.3); conditions are kept as text";
        "set_retention");
    Supported("set_retention", "a power domain made earlier; also needed with `-update`";
        "-domain");
    Supported("set_retention", "element lists, kept as roots with their class; absent and empty differ";
        "-elements", "-exclude_elements");
    Supported("set_retention", "the supply set of the retention logic";
        "-retention_supply");
    Supported("set_retention", "kept; the whole file has to give `-save_signal` with `-restore_signal`, or `-retention_condition`, unless `-no_retention` (UPF0112)";
        "-no_retention", "-save_signal", "-restore_signal", "-use_retention_as_primary");
    Supported("set_retention", "Boolean expressions, kept as text";
        "-save_condition", "-restore_condition", "-retention_condition");
    Supported("set_retention", "`RET_SUP_COR`, `NO_RET_SUP_COR`, `SAV_RES_COR` and `NO_SAV_RES_COR`; a parameter with its negation is an error (UPF0113)";
        "-parameters");
    Supported("set_retention", "pairs of an instance and an optional signal; the empty string is kept (8.3.4)";
        "-instance");
    Supported("set_retention", "refines the strategy of the same name in the same domain, from any scope (5.10)";
        "-update");
    Supported("set_retention", "legacy; read as `-retention_supply` with a supply set of the two nets, with a note (UPF0100)";
        "-retention_power_net", "-retention_ground_net");
    Supported("command", "a named list of retention elements, unique in the scope";
        "set_retention_elements");
    Supported("set_retention_elements", "kept as roots with their class";
        "-elements", "-exclude_elements");
    Supported("set_retention_elements", "kept as written";
        "-applies_to", "-retention_purpose");
    Supported("set_retention_elements", "TRUE or FALSE, TRUE without a value; the default is TRUE";
        "-transitive");
    Supported("command", "`OFF` or `FULL_ON`; a second value is an error (UPF0103)";
        "set_partial_on_translation");
    Supported("command", "kept; no option resets the formats; an affix given twice is an error (UPF0105)";
        "name_format");
    Supported("name_format", "kept as written";
        "-isolation_prefix", "-isolation_suffix", "-level_shift_prefix", "-level_shift_suffix",
        "-implicit_supply_suffix", "-implicit_logic_prefix", "-implicit_logic_suffix");
    Supported("command", "kept; the repeater strategy has to be defined for the domain (UPF0107)";
        "map_repeater_cell");
    Supported("map_repeater_cell", "a power domain made earlier";
        "-domain");
    Supported("map_repeater_cell", "element lists, kept with their class; `-elements {}` is an error";
        "-elements", "-exclude_elements");
    Supported("map_repeater_cell", "library cell names, not checked against the library";
        "-lib_cells");
    Supported("command", "kept; the retention strategies have to be defined for the domain (UPF0107); one of `-lib_cells`, `-lib_cell_type` and `-lib_model_name` is needed (6.37)";
        "map_retention_cell");
    Supported("map_retention_cell", "a power domain made earlier";
        "-domain");
    Supported("map_retention_cell", "element lists, kept with their class";
        "-elements", "-exclude_elements");
    Supported("map_retention_cell", "library cell names and a cell type, not checked against the library";
        "-lib_cells", "-lib_cell_type");
    Supported("map_retention_cell", "the model and its port map go together; net references are kept as written";
        "-lib_model_name", "-port_map");
    Supported("command", "kept; at most one isolation and one level-shifter strategy, defined for the domain (UPF0107)";
        "use_interface_cell");
    Supported("use_interface_cell", "strategies and the domain";
        "-strategy", "-domain");
    Supported("use_interface_cell", "library cell names, not checked against the library";
        "-lib_cells");
    Supported("use_interface_cell", "pairs of a port and a net reference, kept as written";
        "-port_map");
    Supported("use_interface_cell", "element lists, kept with their class";
        "-elements", "-exclude_elements");
    Supported("use_interface_cell", "a clamp value filter; `any` is allowed";
        "-applies_to_clamp");
    Supported("use_interface_cell", "deprecated; Annex D gives no replacement, so it is kept as written, with a note (UPF0104)";
        "-update_any");
    Supported("use_interface_cell", "kept";
        "-force_function");
    Supported("use_interface_cell", "supply sets, kept as written";
        "-inverter_supply_set");
    Supported("command", "a cell definition, kept; the cells and pins are not checked against the library; a second definition of a cell by this command has to agree (UPF0106)";
        "define_always_on_cell", "define_diode_clamp", "define_isolation_cell",
        "define_power_switch_cell", "define_retention_cell");
    Supported("command", "a cell definition, kept; the cells and pins are not checked against the library; definitions of one cell are not compared, since a cell has several";
        "define_level_shifter_cell");
    Supported("define_always_on_cell", "cells and pins; the cell needs `-power_switchable` or `-ground_switchable`";
        "-cells", "-power", "-ground", "-power_switchable", "-ground_switchable");
    Supported("define_always_on_cell", "pin lists and one enable expression (kept as text, empty for none) per list (UPF0101)";
        "-isolated_pins", "-enable");
    Supported("define_diode_clamp", "cells and pins; the type decides which of `-power` and `-ground` is needed; the default type is power";
        "-cells", "-type", "-power", "-ground", "-data_pins");
    Supported("define_isolation_cell", "cells and pins; one of `-enable`, `-pin_groups` and `-no_enable`; a clamp cell has one supply pin, any other isolation cell has both (UPF0116)";
        "-cells", "-power", "-ground", "-enable", "-clamp_cell", "-pin_groups", "-no_enable",
        "-always_on_pins", "-aux_enables", "-power_switchable", "-ground_switchable");
    Supported("define_isolation_cell", "`source`, `sink` (the default), `on`, `off` or `any`; a flag";
        "-valid_location", "-non_dedicated");
    Supported("define_level_shifter_cell", "voltage ranges as pairs; input and output ranges go together and have the same count (UPF0101); a range or ground range is needed (UPF0114); two definitions of one cell, stage and part have to agree (UPF0117)";
        "-input_voltage_range", "-output_voltage_range", "-ground_input_voltage_range",
        "-ground_output_voltage_range");
    Supported("define_level_shifter_cell", "`low_to_high` (the default), `high_to_low` or `both`; `source`, `sink` (the default), `either` or `any`; the stage from 1";
        "-direction", "-valid_location", "-multi_stage");
    Supported("define_level_shifter_cell", "cells and pins; `-power` and `-ground` exclude the pins of their side; `-enable` and `-pin_groups` exclude each other";
        "-cells", "-input_power_pin", "-output_power_pin", "-input_ground_pin",
        "-output_ground_pin", "-ground", "-power", "-enable", "-pin_groups");
    Supported("define_level_shifter_cell", "an expression, kept as text";
        "-bypass_enable");
    Supported("define_power_switch_cell", "cells and pins; a header has the power pair, a footer the ground pair";
        "-cells", "-type", "-power_switchable", "-ground_switchable", "-power", "-ground",
        "-always_on_pins", "-gate_bias_pin");
    Supported("define_power_switch_cell", "expressions, kept as text; a stage 2 output needs the stage 2 enable";
        "-stage_1_enable", "-stage_1_output", "-stage_2_enable", "-stage_2_output");
    Supported("define_retention_cell", "cells and pins";
        "-cells", "-power", "-ground", "-cell_type", "-always_on_pins", "-hold_check",
        "-always_on_components", "-power_switchable", "-ground_switchable");
    Supported("define_retention_cell", "a pin and its level or edge; the same pin and level for both is an error (UPF0106)";
        "-restore_function", "-save_function");
    Supported("define_retention_cell", "expressions, kept as text";
        "-restore_check", "-save_check", "-retention_check");
};

/// The inventory of the reference, one command or option per line.
pub const INVENTORY: &str = include_str!("../data/upf-inventory.tsv");

/// The `(context, name)` of every Supported row that the writer emits: the commands.
pub const WRITES: &[(&str, &str)] = &[
    ("command", "upf_version"),
    ("command", "set_scope"),
    ("command", "create_supply_port"),
    ("command", "create_supply_net"),
    ("command", "create_supply_set"),
    ("command", "associate_supply_set"),
    ("command", "connect_supply_net"),
    ("command", "connect_supply_set"),
    ("command", "set_equivalent"),
    ("command", "set_correlated"),
    ("command", "set_variation"),
    ("command", "add_supply_state"),
    ("command", "add_port_state"),
    ("command", "create_power_domain"),
    ("command", "create_composite_domain"),
    ("command", "create_logic_port"),
    ("command", "create_logic_net"),
    ("command", "connect_logic_net"),
    ("command", "add_power_state"),
    ("command", "add_state_transition"),
    ("command", "create_power_state_group"),
    ("command", "create_pst"),
    ("command", "add_pst_state"),
    ("command", "create_power_switch"),
    ("command", "map_power_switch"),
    ("command", "set_design_attributes"),
    ("command", "set_port_attributes"),
    ("command", "define_power_model"),
    ("command", "apply_power_model"),
    ("command", "add_parameter"),
    ("command", "set_isolation"),
    ("command", "set_level_shifter"),
    ("command", "set_repeater"),
    ("command", "set_retention"),
    ("command", "set_retention_elements"),
    ("command", "set_partial_on_translation"),
    ("command", "name_format"),
    ("command", "map_repeater_cell"),
    ("command", "map_retention_cell"),
    ("command", "use_interface_cell"),
    ("command", "define_always_on_cell"),
    ("command", "define_diode_clamp"),
    ("command", "define_isolation_cell"),
    ("command", "define_level_shifter_cell"),
    ("command", "define_power_switch_cell"),
    ("command", "define_retention_cell"),
];
