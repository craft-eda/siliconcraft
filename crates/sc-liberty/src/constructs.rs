//! The Liberty construct table: what the reader uses, drops and rejects.
//!
//! The table covers the Liberty User Guides and Reference Manual Suite R-2020.09. A context is
//! the enclosing group. Rows for groups the reader skips as a whole document what is inside
//! them.

use sc_api::construct_table;
use sc_format::coverage::Construct;

/// Every construct the reader knows, by (context, name). A name ending in `*` matches any
/// name with that prefix. Anything not listed is unknown (`LIB0006`).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("library", ""; "time_unit", "capacitive_load_unit", "lu_table_template", "cell",
        "type", "bus_naming_style");
    Supported("library", "the voltage and current units, the supply voltages and the input and output levels reach the I/O cell roles";
        "voltage_unit", "current_unit", "voltage_map", "input_voltage", "output_voltage",
        "define_cell_area");
    Supported("input_voltage", ""; "vil", "vih", "vimin", "vimax");
    Supported("output_voltage", ""; "vol", "voh", "vomin", "vomax");
    Supported("type", ""; "base_type", "bit_from", "bit_to", "bit_width", "data_type",
        "downto");
    Supported("library", ""; "input_threshold_pct_rise", "input_threshold_pct_fall",
        "output_threshold_pct_rise", "output_threshold_pct_fall",
        "slew_lower_threshold_pct_rise", "slew_lower_threshold_pct_fall",
        "slew_upper_threshold_pct_rise", "slew_upper_threshold_pct_fall",
        "slew_derate_from_library", "default_max_transition", "default_max_capacitance",
        "default_max_fanout", "default_fanout_load");
    Supported("library", "only `table_lookup` is supported, and it is the default when absent";
        "delay_model");
    Supported("lu_table_template", ""; "variable_1", "variable_2", "index_1", "index_2");
    Supported("cell", ""; "area", "cell_footprint", "dont_use", "pin", "pg_pin", "ff", "latch",
        "clock_gating_integrated_cell", "is_clock_gating_cell", "is_isolation_cell",
        "is_clock_isolation_cell", "is_level_shifter", "level_shifter_type", "always_on",
        "retention_cell", "switch_cell_type", "bus", "bundle", "type", "bus_naming_style");
    Supported("cell", "the I/O cell flags reach the I/O cell roles";
        "pad_cell", "is_filler_cell", "dont_touch");
    Ignored("cell", "cell area resource lost: it is read only under the name that a define_cell_area gives it";
        "bond_pads");
    Supported("bus", ""; "pin", "bus_type", "capacitance", "direction", "function", "clock",
        "timing");
    Supported("bundle", ""; "members", "pin", "capacitance", "direction", "function", "timing");
    Supported("pg_pin", ""; "pg_type", "voltage_name", "is_pad");
    Supported("ff", ""; "clocked_on", "next_state", "clear", "preset", "clocked_on_also",
        "clear_preset_var1", "clear_preset_var2");
    Supported("latch", ""; "enable", "data_in", "clear", "preset", "enable_also",
        "clear_preset_var1", "clear_preset_var2");
    Supported("pin", ""; "direction", "capacitance", "rise_capacitance", "fall_capacitance",
        "max_transition", "max_capacitance", "max_fanout", "fanout_load", "clock", "function",
        "three_state", "timing", "is_pad", "drive_current", "related_power_pin",
        "related_ground_pin", "input_voltage", "output_voltage",
        "clock_gate_clock_pin", "clock_gate_enable_pin", "clock_gate_test_pin",
        "clock_gate_obs_pin", "clock_gate_out_pin", "input_threshold_pct_rise",
        "input_threshold_pct_fall", "slew_lower_threshold_pct_rise",
        "slew_lower_threshold_pct_fall", "slew_upper_threshold_pct_rise",
        "slew_upper_threshold_pct_fall");
    Supported("timing", "a related_pin that is an output pin is read as an arc from that pin (RM p330); the library build notes it (LB0081)";
        "related_pin");
    Supported("timing", ""; "timing_type", "timing_sense", "when", "cell_rise",
        "cell_fall", "rise_transition", "fall_transition", "rise_constraint",
        "fall_constraint");
    Supported("table", ""; "values", "index_1", "index_2");
    Error("library", "include files are not supported"; "include_file");
    Error("library", "model groups hold cell data, which would be lost; write a cell group";
        "model");
    Error("table", "three-dimensional tables are not supported"; "index_3");
    Ignored("library", "library setting lost"; "technology", "define",
        "driver_model", "min_pulse_width_mode", "revision", "normalized_driver_waveform",
        "library_features", "in_place_swap_mode", "simulation", "default_*",
        "comment", "date", "distance_unit", "dist_conversion_factor", "critical_area_lut_template",
        "base_curves", "compact_lut_template", "fall_net_delay", "fall_transition_degradation",
        "fpga_isd", "maxcap_lut_template", "maxtrans_lut_template", "part", "rise_net_delay",
        "rise_transition_degradation", "sensitization", "user_parameters", "is_soi",
        "k_temp_cell_rise", "k_temp_cell_fall", "k_temp_fall_propagation", "k_temp_fall_transition",
        "k_temp_pin_cap", "k_temp_rise_propagation", "k_temp_rise_transition", "k_volt_cell_fall",
        "k_volt_cell_rise", "k_volt_fall_propagation", "k_volt_fall_transition", "k_volt_pin_cap",
        "k_volt_rise_propagation", "k_volt_rise_transition", "timing",
        "define_group");
    Ignored("library", "operating point data lost"; "operating_conditions",
        "default_operating_conditions", "nom_process", "nom_temperature",
        "voltage_state_range_list",
        "k_process_cell_fall", "k_process_cell_rise", "k_process_fall_propagation",
        "k_process_fall_transition", "k_process_pin_cap", "k_process_rise_propagation",
        "k_process_rise_transition");
    Ignored("library", "current model lost"; "output_current_template");
    Ignored("library", "power data lost"; "switching_power_split_model",
        "pg_current_template", "power_model");
    Supported("library", "the power data reaches the library build as read, in the units of the file";
        "nom_voltage", "leakage_power_unit", "power_lut_template");
    Supported("library", "the leakage of a cell that gives none, or a negative one (the library build applies it)";
        "default_cell_leakage_power");
    Supported("power_lut_template", ""; "variable_1", "variable_2", "variable_3", "index_1",
        "index_2", "index_3");
    Supported("library", ""; "wire_load", "wire_load_selection", "default_wire_load",
        "default_wire_load_mode", "pulling_resistance_unit");
    Supported("wire_load", ""; "area", "capacitance", "resistance", "slope", "fanout_length");
    Supported("wire_load_selection", ""; "wire_load_from_area");
    Ignored("library", "wire load table data lost"; "wire_load_table");
    Ignored("library", "wire capacitance and resistance scale factors lost";
        "k_process_wire_cap", "k_temp_rise_wire_resistance", "k_temp_wire_cap",
        "k_volt_wire_cap");
    Ignored("library", "variation data lost"; "ocv_table_template",
        "ocv_derate", "ocv_arc_depth", "va_parameters");
    Ignored("cell", "cell attribute lost"; "statetable",
        "driver_waveform_rise", "driver_waveform_fall",
        "antenna_diode_type", "auxiliary_pad_cell", "base_name",
        "contention_condition", "dont_fault", "driver_type", "driver_waveform", "fpga_cell_type",
        "fpga_isd", "interface_timing", "io_type", "is_pad", "is_pll_cell",
        "is_soi", "map_only", "pad_type", "preferred",
        "sensitization_master", "single_bit_degenerate", "timing_model_type",
        "use_for_size_only", "physical_variant_cells", "pin_equal", "pin_name_map",
        "critical_area_table", "clear_condition", "clock_condition", "ff_bank", "latch_bank",
        "fpga_condition", "generated_clock",
        "intrinsic_parasitic", "lut", "mode_definition", "preset_condition", "retention_condition");
    Supported("cell", "the scan roles of the flops come from the test cell"; "test_cell");
    Ignored("cell", "soft error rate data lost"; "soft_error_rate");
    Supported("cell", ""; "leakage_power", "cell_leakage_power");
    Ignored("cell", "power data lost"; "power_cell_type",
        "power_gating_cell", "dynamic_current", "leakage_current", "pg_setting_definition");
    Ignored("cell", "operating point data lost"; "input_voltage_range", "output_voltage_range",
        "ground_input_voltage_range", "ground_output_voltage_range");
    Ignored("pg_pin", "power and ground connections lost"; "physical_connection", "direction",
        "related_bias_pin");
    Supported("pin", ""; "internal_power");
    Ignored("pin", "power data lost"; "power_down_function",
        "alive_during_power_up", "antenna_diode_related_power_pins", "permit_power_down", "alive_during_partial_power_down", "pg_function",
        "power_gating_pin");
    Ignored("pin", "pin attribute lost"; "related_bias_pin",
        "nextstate_type", "input_signal_level", "isolation_cell_data_pin",
        "isolation_cell_enable_pin", "level_shifter_data_pin",
        "min_capacitance", "always_on", "internal_node", "state_function",
        "antenna_diode_related_ground_pins",
        "antenna_diode_type", "bit_width", "clamp_0_function", "clamp_1_function",
        "clamp_z_function", "clamp_latch_function",
        "clock_isolation_cell_clock_pin", "complementary_pin", "connection_class", "data_in_type",
        "dont_fault", "driver_type", "driver_waveform", "fault_model", "has_builtin_pad",
        "has_pass_gate", "hysteresis", "illegal_clamp_condition", "input_map", "inverted_output",
        "is_analog", "is_pll_reference_pin", "is_pll_feedback_pin", "is_pll_output_pin",
        "is_unbuffered", "is_isolated", "isolation_enable_condition", "level_shifter_enable_pin",
        "map_to_logic", "min_fanout", "min_period", "min_pulse_width_high", "min_pulse_width_low",
        "multicell_pad_pin", "output_signal_level", "output_signal_level_high",
        "output_signal_level_low", "pin_func_type", "prefer_tied", "primary_output",
        "pulling_resistance", "pulse_clock", "restore_action", "restore_condition",
        "restore_edge_type", "save_action", "save_condition", "std_cell_main_rail",
        "switch_function", "switch_pin", "x_function", "fall_capacitance_range", "retention_pin",
        "rise_capacitance_range", "input_ccb", "output_ccb", "max_cap", "max_trans",
        "min_pulse_width", "minimum_period", "tlatch", "driver_waveform_rise",
        "driver_waveform_fall", "is_unconnected", "max_input_delta_overdrive_high",
        "max_input_delta_underdrive_high", "pull_up_function", "pull_down_function",
        "bus_hold_function", "open_drain_function", "open_source_function",
        "resistive_function", "resistive_0_function", "resistive_1_function");
    Error("pin", "the reference names this group without describing it"; "input_signal_swing",
        "output_signal_swing", "pin_capacitance");
    Supported("pin", "the scan roles of the flops come from the test roles of the pins";
        "signal_type");
    Ignored("pin", "test data lost"; "test_output_only");
    Ignored("timing", "timing attribute lost"; "sdf_cond", "sim_opt",
        "violation_delay_degrade_pct", "related_output_pin", "clock_gating_flag",
        "default_timing", "fpga_arc_condition", "interdependence_id",
        "output_signal_level_high", "output_signal_level_low", "sdf_cond_end", "sdf_cond_start",
        "sdf_edges", "active_input_ccb", "active_output_ccb", "function", "mode",
        "pin_name_map", "propagating_ccb", "reference_input", "wave_rise", "wave_fall",
        "wave_rise_time_interval", "wave_fall_time_interval", "cell_degradation",
        "sensitization_master", "when_end", "when_start",
        "wave_rise_sampling_index", "wave_fall_sampling_index");
    Ignored("timing", "current model lost"; "output_current_rise", "output_current_fall",
        "ccs_retain_rise", "ccs_retain_fall", "compact_ccs_retain_rise", "compact_ccs_retain_fall",
        "compact_ccs_rise", "compact_ccs_fall");
    Ignored("timing", "noise model lost"; "receiver_capacitance", "receiver_capacitance_fall",
        "receiver_capacitance_rise", "receiver_capacitance1_fall", "receiver_capacitance1_rise",
        "receiver_capacitance2_fall", "receiver_capacitance2_rise");
    Ignored("library", "physical data lost"; "device_layer", "poly_layer", "routing_layer",
        "cont_layer");
    Ignored("critical_area_lut_template", "data of a dropped group lost"; "variable_1", "index_1");
    Ignored("base_curves", "data of a dropped group lost"; "base_curve_type", "curve_x",
        "curve_y");
    Ignored("compact_lut_template", "data of a dropped group lost"; "base_curves_group",
        "variable_1", "variable_2", "variable_3", "index_1", "index_2", "index_3");
    Ignored("library", "characterization setting lost"; "char_config");
    Ignored("library", "soft error rate data lost"; "altitude_unit",
        "soft_error_rate_confidence", "default_soft_error_rate", "soft_error_rate_template");
    Ignored("char_config", "power data lost"; "internal_power_calculation");
    Ignored("char_config", "data of a dropped group lost";
        "three_state_disable_measurement_method", "three_state_disable_monitor_node",
        "three_state_cap_add_to_load_index", "driver_waveform", "driver_waveform_rise",
        "driver_waveform_fall", "input_stimulus_transition", "input_stimulus_interval",
        "unrelated_output_net_capacitance", "default_value_selection_method",
        "default_value_selection_method_rise", "default_value_selection_method_fall",
        "merge_tolerance_abs", "merge_tolerance_rel", "merge_selection", "pin",
        "base_curves_group", "values");
    Ignored("char_config", "current model lost"; "three_state_disable_current_threshold_abs",
        "three_state_disable_current_threshold_rel", "ccs_timing_segment_voltage_tolerance_rel",
        "ccs_timing_delay_tolerance_rel", "ccs_timing_voltage_margin_tolerance_rel");
    Ignored("char_config", "noise model lost";
        "receiver_capacitance1_voltage_lower_threshold_pct_rise",
        "receiver_capacitance1_voltage_upper_threshold_pct_rise",
        "receiver_capacitance1_voltage_lower_threshold_pct_fall",
        "receiver_capacitance1_voltage_upper_threshold_pct_fall",
        "receiver_capacitance2_voltage_lower_threshold_pct_rise",
        "receiver_capacitance2_voltage_upper_threshold_pct_rise",
        "receiver_capacitance2_voltage_lower_threshold_pct_fall",
        "receiver_capacitance2_voltage_upper_threshold_pct_fall");
    Ignored("char_config", "threshold setting lost";
        "capacitance_voltage_lower_threshold_pct_rise",
        "capacitance_voltage_lower_threshold_pct_fall",
        "capacitance_voltage_upper_threshold_pct_rise",
        "capacitance_voltage_upper_threshold_pct_fall");
    Ignored("library", "noise model lost"; "dc_current_template",
        "receiver_capacitance_rise_threshold_pct", "receiver_capacitance_fall_threshold_pct",
        "noise_lut_template");
    Ignored("dc_current_template", "data of a dropped group lost"; "variable_1", "variable_2",
        "variable_3", "index_1", "index_2", "index_3");
    Ignored("library", "electromigration data lost"; "em_lut_template",
        "em_temp_degradation_factor");
    Ignored("library", "data of a dropped group lost"; "iv_lut_template", "poly_template",
        "propagation_lut_template");
    Ignored("em_lut_template", "data of a dropped group lost"; "variable_1", "variable_2",
        "variable_3", "index_1", "index_2");
    Ignored("fall_net_delay", "data of a dropped group lost"; "index_1", "index_2", "values");
    Ignored("fall_transition_degradation", "data of a dropped group lost"; "index_1", "index_2",
        "values");
    Ignored("fpga_isd", "data of a dropped group lost"; "drive", "io_type");
    Ignored("fpga_isd", "threshold setting lost"; "slew");
    Ignored("lu_table_template", "template attribute lost"; "variable_3", "variable_4",
        "index_3");
    Ignored("maxcap_lut_template", "data of a dropped group lost"; "variable_1", "variable_2",
        "index_1", "index_2");
    Ignored("maxtrans_lut_template", "data of a dropped group lost"; "variable_1", "variable_2",
        "index_1", "index_2");
    Ignored("normalized_driver_waveform", "data of a dropped group lost";
        "driver_waveform_name", "index_1", "index_2", "values");
    Ignored("operating_conditions", "data of a dropped group lost"; "calc_mode", "parameteri",
        "tree_type");
    Ignored("operating_conditions", "operating point data lost"; "process", "process_label",
        "temperature", "voltage");
    Ignored("output_current_template", "data of a dropped group lost"; "variable_1",
        "variable_2", "variable_3", "index_1", "index_2", "index_3", "index3");
    Ignored("part", "data of a dropped group lost"; "default_step_level", "fpga_isd",
        "num_blockrams", "num_cols", "num_ffs", "num_luts", "num_rows", "pin_count",
        "max_count", "valid_speed_grade", "valid_step_level", "speed_grade",
        "valid_step_levels");
    Ignored("speed_grade", "data of a dropped group lost"; "fpga_isd", "step_level");
    Ignored("pg_current_template", "data of a dropped group lost"; "variable_1", "variable_2",
        "variable_3", "variable_4", "index_1", "index_2", "index_3", "index_4");
    Ignored("power_lut_template", "template attribute lost"; "domain");
    Ignored("rise_net_delay", "data of a dropped group lost"; "index_1");
    Ignored("rise_transition_degradation", "data of a dropped group lost"; "index_1", "index_2",
        "values");
    Ignored("sensitization", "data of a dropped group lost"; "pin_names", "vector");
    Ignored("user_parameters", "data of a dropped group lost"; "parameteri");
    Ignored("voltage_state_range_list", "operating point data lost"; "voltage_state_range");
    Ignored("wire_load_table", "data of a dropped group lost"; "fanout_area",
        "fanout_capacitance", "fanout_length", "fanout_resistance", "library");
    Ignored("cell", "electromigration data lost"; "em_temp_degradation_factor");
    Ignored("cell", "physical data lost"; "is_macro_cell", "pin_opposite", "resource_usage");
    Ignored("cell", "threshold setting lost"; "slew_type", "threshold_voltage_group");
    Ignored("critical_area_table", "data of a dropped group lost"; "defect_type", "index_1",
        "values");
    Ignored("critical_area_table", "physical data lost"; "related_layer");
    Ignored("bus", "multibit scan chain data lost"; "scan_start_pin", "scan_pin_inverted");
    Ignored("cell", "characterization setting lost"; "char_config");
    Ignored("clear_condition", "data of a dropped group lost"; "input", "required_condition");
    Ignored("clock_condition", "data of a dropped group lost"; "clocked_on", "clocked_on_also",
        "required_condition", "required_condition_also", "hold_state", "hold_state_also");
    Ignored("dynamic_current", "data of a dropped group lost"; "related_inputs",
        "related_outputs", "typical_capacitances", "when");
    Ignored("dynamic_current", "power data lost"; "switching_group");
    Ignored("switching_group", "power data lost"; "input_switching_condition",
        "output_switching_condition", "min_input_switching_count", "max_input_switching_count",
        "pg_current");
    Ignored("pg_current", "data of a dropped group lost"; "vector", "value");
    Ignored("pg_current", "power data lost"; "compact_ccs_power");
    Ignored("compact_ccs_power", "data of a dropped group lost"; "base_curves_group",
        "index_output", "index_1", "index_2", "index_3", "index_4", "values");
    Ignored("vector", "data of a dropped group lost"; "index_1", "index_2", "index_3",
        "index_4", "index_output", "reference_time", "values");
    Ignored("ff_bank", "data of a dropped group lost"; "clocked_on", "next_state", "clear",
        "preset", "clear_preset_var1", "clear_preset_var2", "clocked_on_also");
    Ignored("fpga_condition", "data of a dropped group lost"; "fpga_condition_value");
    Ignored("fpga_condition_value", "data of a dropped group lost"; "fpga_arc_condition");
    Ignored("generated_clock", "data of a dropped group lost"; "clock_pin", "master_pin",
        "divided_by", "multiplied_by", "invert", "duty_cycle", "edges", "shifts");
    Ignored("intrinsic_parasitic", "data of a dropped group lost"; "when", "mode",
        "intrinsic_capacitance", "intrinsic_resistance", "total_capacitance");
    Ignored("intrinsic_parasitic", "power data lost"; "reference_pg_pin");
    Ignored("intrinsic_capacitance", "data of a dropped group lost"; "value", "lut_values");
    Ignored("intrinsic_capacitance", "power data lost"; "reference_pg_pin");
    Ignored("intrinsic_resistance", "data of a dropped group lost"; "related_output",
        "lut_values", "value");
    Ignored("intrinsic_resistance", "power data lost"; "reference_pg_pin");
    Ignored("latch_bank", "data of a dropped group lost"; "enable", "enable_also", "data_in",
        "clear", "preset", "clear_preset_var1", "clear_preset_var2");
    Ignored("leakage_current", "data of a dropped group lost"; "when", "value", "mode");
    Ignored("leakage_current", "power data lost"; "pg_current", "gate_leakage");
    Ignored("gate_leakage", "data of a dropped group lost"; "input_low_value",
        "input_high_value");
    Supported("leakage_power", ""; "value", "when", "related_pg_pin");
    Supported("leakage_power", "a group with a mode is read, and the library build does not use it (LB0122)";
        "mode");
    Ignored("leakage_power", "power data lost"; "power_level");
    Ignored("lut", "data of a dropped group lost"; "input_pins");
    Ignored("mode_definition", "data of a dropped group lost"; "mode_value");
    Ignored("mode_value", "data of a dropped group lost"; "when", "sdf_cond", "sdf");
    Ignored("mode_value", "power data lost"; "pg_setting");
    Ignored("pg_setting_definition", "power data lost"; "default_pg_setting",
        "pg_setting_value", "pg_setting_transition");
    Ignored("pg_setting_definition", "data of a dropped group lost";
        "illegal_transition_if_undefined", "mode_definition");
    Ignored("pg_setting_value", "power data lost"; "pg_pin_condition", "pg_setting_condition",
        "pg_pin_active_state", "pg_setting_active_state");
    Ignored("pg_setting_transition", "data of a dropped group lost"; "is_illegal", "start_setting",
        "end_setting");
    Ignored("pg_pin", "power data lost"; "user_pg_type");
    Ignored("pg_pin", "power pin attribute lost"; "is_insulated", "tied_to");
    Ignored("preset_condition", "data of a dropped group lost"; "input", "required_condition");
    Ignored("retention_condition", "power data lost"; "power_down_function");
    Ignored("retention_condition", "data of a dropped group lost"; "required_condition");
    Supported("test_cell", ""; "ff", "pin");
    Ignored("test_cell", "data of a dropped group lost"; "ff_bank", "latch", "latch_bank",
        "statetable");
    Supported("test_cell.pin", ""; "function", "signal_type", "direction");
    Ignored("test_cell.pin", "data of a dropped group lost"; "statetable", "test_output_only");
    Error("model", "model groups hold cell data, which would be lost; write a cell group";
        "cell_name", "short");
    Ignored("pin", "current model lost"; "fall_current_slope_after_threshold",
        "fall_current_slope_before_threshold", "pulling_current",
        "rise_current_slope_after_threshold", "rise_current_slope_before_threshold");
    Ignored("pin", "threshold setting lost"; "fall_time_after_threshold",
        "fall_time_before_threshold", "rise_time_after_threshold", "rise_time_before_threshold",
        "slew_control");
    Ignored("pin", "noise model lost"; "ccsn_first_stage", "ccsn_last_stage",
        "receiver_capacitance", "steady_state_resistance");
    Ignored("ccsn_first_stage", "data of a dropped group lost"; "is_inverting", "is_needed",
        "is_pass_gate", "stage_type", "when", "mode", "related_ccb_node");
    Ignored("ccsn_first_stage", "noise model lost"; "miller_cap_fall", "miller_cap_rise",
        "dc_current", "propagated_noise_low", "propagated_noise_rise", "propagated_noise_high");
    Ignored("ccsn_first_stage", "operating point data lost"; "output_voltage_fall",
        "output_voltage_rise");
    Ignored("output_voltage_fall", "data of a dropped group lost"; "index_1", "index_2");
    Ignored("propagated_noise_high", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "index_4", "values");
    Ignored("pin", "characterization setting lost"; "char_config");
    Ignored("pin", "electromigration data lost"; "electromigration");
    Ignored("electromigration", "data of a dropped group lost"; "related_pin",
        "related_bus_pins", "when", "index_1", "index_2", "values");
    Ignored("electromigration", "electromigration data lost"; "em_max_toggle_rate",
        "lifetime_profile");
    Ignored("em_max_toggle_rate", "current model lost"; "current_type");
    Ignored("em_max_toggle_rate", "data of a dropped group lost"; "index_1");
    Ignored("input_ccb", "data of a dropped group lost"; "related_ccb_node");
    Ignored("internal_power", "physical data lost"; "equal_or_opposite_output");
    Supported("internal_power", ""; "related_pin", "when", "related_pg_pin", "rise_power",
        "fall_power", "power");
    Ignored("internal_power", "data of a dropped group lost"; "falling_together_group",
        "rising_together_group", "mode", "domain");
    Ignored("internal_power", "power data lost"; "power_level", "switching_interval",
        "switching_together_group");
    Supported("fall_power", ""; "index_1", "index_2", "index_3", "values");
    Supported("power", ""; "index_1", "index_2", "index_3", "values");
    Supported("rise_power", ""; "index_1", "index_2", "index_3", "values");
    Ignored("fall_power", "table attribute lost"; "float");
    Ignored("power", "table attribute lost"; "float");
    Ignored("rise_power", "table attribute lost"; "float");
    Ignored("min_pulse_width", "data of a dropped group lost"; "constraint_high",
        "constraint_low", "when", "sdf_cond", "mode");
    Ignored("minimum_period", "data of a dropped group lost"; "constraint", "when", "sdf_cond",
        "mode");
    Ignored("receiver_capacitance1_fall", "data of a dropped group lost"; "values", "timing");
    Ignored("receiver_capacitance_fall", "data of a dropped group lost"; "segment", "values");
    Ignored("receiver_capacitance_rise", "data of a dropped group lost"; "mode", "when");
    Ignored("receiver_capacitance_rise", "characterization setting lost"; "char_when");
    Ignored("receiver_capacitance", "characterization setting lost"; "char_when_fall",
        "char_when_rise");
    Ignored("timing", "characterization setting lost"; "char_config", "char_when",
        "char_when_rise", "char_when_fall");
    Ignored("timing", "variation data lost"; "ocv_sigma_cell_fall", "ocv_sigma_cell_rise",
        "ocv_sigma_fall_constraint", "ocv_sigma_fall_transition", "ocv_sigma_rise_constraint",
        "ocv_sigma_rise_transition", "ocv_sigma_retaining_fall", "ocv_sigma_retaining_rise",
        "ocv_sigma_retain_fall_slew", "ocv_sigma_retain_rise_slew", "ocv_mean_shift_cell_rise",
        "ocv_mean_shift_cell_fall", "ocv_mean_shift_rise_transition",
        "ocv_mean_shift_fall_transition", "ocv_mean_shift_rise_constraint",
        "ocv_mean_shift_fall_constraint", "ocv_mean_shift_retaining_rise",
        "ocv_mean_shift_retaining_fall", "ocv_mean_shift_retain_rise_slew",
        "ocv_mean_shift_retain_fall_slew", "ocv_skewness_cell_rise", "ocv_skewness_cell_fall",
        "ocv_skewness_rise_transition", "ocv_skewness_fall_transition",
        "ocv_skewness_rise_constraint", "ocv_skewness_fall_constraint", "timing_based_variation",
        "ocv_skewness_retaining_rise", "ocv_skewness_retaining_fall",
        "ocv_skewness_retain_rise_slew", "ocv_skewness_retain_fall_slew", "ocv_std_dev_cell_rise",
        "ocv_std_dev_cell_fall", "ocv_std_dev_rise_transition", "ocv_std_dev_fall_transition",
        "ocv_std_dev_rise_constraint", "ocv_std_dev_fall_constraint", "ocv_std_dev_retaining_rise",
        "ocv_std_dev_retaining_fall", "ocv_std_dev_retain_rise_slew",
        "ocv_std_dev_retain_fall_slew");
    Ignored("timing", "timing table lost"; "retaining_fall", "retaining_rise");
    Ignored("timing", "threshold setting lost"; "retain_fall_slew", "retain_rise_slew");
    Ignored("table", "table attribute lost"; "intermediate_values");
    Ignored("pin", "variation data lost"; "pin_based_variation");
    Ignored("pin", "pin attribute lost"; "min_transition", "ground_input_voltage_range",
        "ground_output_voltage_range");
    Ignored("pin", "power pin attribute lost"; "input_signal_level_low", "input_signal_level_high");
    Ignored("ocv_sigma_cell_fall", "variation data lost"; "sigma_type");
    Ignored("ocv_sigma_fall_transition", "variation data lost"; "sigma_type");
    Ignored("output_current_fall", "data of a dropped group lost"; "vector");
    Ignored("retaining_fall", "data of a dropped group lost"; "index_1", "index_2", "index_3",
        "values");
    Ignored("retaining_rise", "data of a dropped group lost"; "index_1", "index_2", "index_3",
        "values");
    Ignored("tlatch", "data of a dropped group lost"; "edge_type", "tdisable");
    Ignored("dc_current", "data of a dropped group lost"; "related_switch_pin");
    Ignored("dc_current", "power data lost"; "related_internal_pg_pin");
    Ignored("timing_based_variation", "data of a dropped group lost"; "va_parameters",
        "nominal_va_values", "va_rise_constraint", "va_fall_constraint");
    Ignored("timing_based_variation", "current model lost"; "va_compact_ccs_rise",
        "va_compact_ccs_fall", "va_compact_ccs_retain_rise", "va_compact_ccs_retain_fall");
    Ignored("ocv_derate", "variation data lost"; "ocv_derate_factors");
    Ignored("statetable", "data of a dropped group lost"; "table");
    Ignored("ocv_table_template", "data of a dropped group lost"; "variable_1", "variable_2",
        "index_1", "index_2");
    Ignored("cell", "variation data lost"; "ocv_derate", "ocv_arc_depth", "ocv_derate_group",
        "ocv_derate_distance_group");
    Ignored("cell", "cell attribute lost"; "is_differential_level_shifter");
    Ignored("ocv_derate_factors", "data of a dropped group lost"; "rf_type", "path_type",
        "index_1", "index_2", "values");
    Ignored("ocv_derate_factors", "variation data lost"; "derate_type");
    Ignored("ocv_sigma_cell_rise", "variation data lost"; "sigma_type");
    Ignored("ocv_sigma_rise_transition", "variation data lost"; "sigma_type");
    Ignored("ocv_sigma_retaining_rise", "variation data lost"; "sigma_type");
    Ignored("ocv_sigma_retaining_fall", "variation data lost"; "sigma_type");
    Ignored("ocv_sigma_retain_rise_slew", "variation data lost"; "sigma_type");
    Ignored("ocv_sigma_retain_fall_slew", "variation data lost"; "sigma_type");
    Ignored("cell_degradation", "data of a dropped group lost"; "index_1", "index_2", "index_3",
        "values");
    Ignored("ocv_sigma_cell_fall", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_cell_rise", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_fall_constraint", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_fall_transition", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_rise_constraint", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_rise_transition", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_retaining_fall", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_retaining_rise", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_retain_fall_slew", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_sigma_retain_rise_slew", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_mean_shift_cell_rise", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_mean_shift_cell_fall", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_mean_shift_rise_transition", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_mean_shift_fall_transition", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_mean_shift_rise_constraint", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_mean_shift_fall_constraint", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_mean_shift_retaining_rise", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_mean_shift_retaining_fall", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_mean_shift_retain_rise_slew", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_mean_shift_retain_fall_slew", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_skewness_cell_rise", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_skewness_cell_fall", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values");
    Ignored("ocv_skewness_rise_transition", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_skewness_fall_transition", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_skewness_rise_constraint", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_skewness_fall_constraint", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("receiver_capacitance", "noise model lost"; "receiver_capacitance1_fall",
        "receiver_capacitance1_rise", "receiver_capacitance2_fall", "receiver_capacitance2_rise",
        "receiver_capacitance_fall", "receiver_capacitance_rise");
    Ignored("va_compact_ccs_rise", "data of a dropped group lost"; "va_values");
    Ignored("va_compact_ccs_fall", "data of a dropped group lost"; "va_values");
    Ignored("va_rise_constraint", "data of a dropped group lost"; "va_values");
    Ignored("va_fall_constraint", "data of a dropped group lost"; "va_values");
    Ignored("va_receiver_capacitance1_rise", "data of a dropped group lost"; "va_values");
    Ignored("va_receiver_capacitance1_fall", "data of a dropped group lost"; "va_values");
    Ignored("va_receiver_capacitance2_rise", "data of a dropped group lost"; "va_values");
    Ignored("va_receiver_capacitance2_fall", "data of a dropped group lost"; "va_values");
    Ignored("va_compact_ccs_retain_rise", "data of a dropped group lost"; "va_values");
    Ignored("va_compact_ccs_retain_fall", "data of a dropped group lost"; "va_values");
    Ignored("default_soft_error_rate", "data of a dropped group lost"; "index_1", "index_2",
        "values");
    Ignored("soft_error_rate", "data of a dropped group lost"; "index_1", "index_2", "values");
    Ignored("soft_error_rate_template", "data of a dropped group lost"; "variable_1",
        "variable_2", "index_1", "index_2");
    Ignored("compact_ccs_rise", "data of a dropped group lost"; "base_curves_group", "values");
    Ignored("compact_ccs_fall", "data of a dropped group lost"; "base_curves_group", "values");
    Ignored("compact_ccs_retain_rise", "data of a dropped group lost"; "base_curves_group",
        "index_1", "index_2", "index_3", "values");
    Ignored("compact_ccs_retain_fall", "data of a dropped group lost"; "base_curves_group",
        "index_1", "index_2", "index_3", "values");
    Ignored("iv_lut_template", "data of a dropped group lost"; "variable_1", "index_1");
    Ignored("poly_template", "data of a dropped group lost"; "variables", "variable_*",
        "mapping", "domain");
    Ignored("noise_lut_template", "data of a dropped group lost"; "variable_1", "variable_2",
        "index_1", "index_2");
    Ignored("propagation_lut_template", "data of a dropped group lost"; "variable_1",
        "variable_2", "variable_3", "index_1", "index_2", "index_3");
    Ignored("ocv_std_dev_cell_rise", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_cell_fall", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_rise_transition", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_fall_transition", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_rise_constraint", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_fall_constraint", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_retaining_rise", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_retaining_fall", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_retain_rise_slew", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_std_dev_retain_fall_slew", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_skewness_retaining_rise", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_skewness_retaining_fall", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_skewness_retain_rise_slew", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    Ignored("ocv_skewness_retain_fall_slew", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values");
    // User Guide Volume 1 beyond the chapters cited before, and the CCS characterization guides.
    Ignored("library", "library setting lost"; "routing_layers", "piece_type", "piece_define");
    Ignored("library", "operating point data lost"; "timing_range", "power_supply",
        "k_process_nochange_rise", "k_process_nochange_fall", "k_volt_nochange_rise",
        "k_volt_nochange_fall", "k_temp_nochange_rise", "k_temp_nochange_fall");
    Ignored("power_supply", "operating point data lost"; "default_power_rail", "power_rail");
    Ignored("operating_conditions", "operating point data lost"; "power_rail");
    Error("library", "scaled_cell groups hold derated cell timing, which would be lost; write a cell group";
        "scaled_cell");
    Error("cell", "include files are not supported"; "include_file");
    Ignored("wire_load", "interconnect delay data lost"; "interconnect_delay");
    Ignored("interconnect_delay", "data of a dropped group lost"; "values");
    Ignored("cell", "cell attribute lost"; "vhdl_name", "is_decap_cell",
        "is_tap_cell", "short");
    Ignored("cell", "physical data lost"; "driver_sites");
    Ignored("cell", "power data lost"; "rail_connection", "dc_current");
    Ignored("dc_current", "power data lost"; "related_pg_pin", "values");
    Ignored("ff", "power data lost"; "power_down_function");
    Ignored("latch", "power data lost"; "power_down_function");
    Ignored("ff_bank", "power data lost"; "power_down_function");
    Ignored("latch_bank", "power data lost"; "power_down_function");
    Ignored("statetable", "power data lost"; "power_down_function");
    Ignored("pg_pin", "power pin attribute lost"; "std_cell_main_rail", "permit_power_down",
        "switch_function", "pg_function");
    Ignored("pin", "pin attribute lost"; "reference_input", "illegal_clamp_function");
    Error("pin", "bus_type is an attribute of a bus group, not of a pin"; "bus_type");
    Ignored("pin", "operating point data lost"; "input_voltage_range", "output_voltage_range",
        "output_signal_voltage_low", "output_signal_voltage_high");
    Ignored("timing", "operating point data lost"; "output_signal_voltage_low",
        "output_signal_voltage_high");
    Ignored("pin", "noise model lost"; "steady_state_resistance_above_high",
        "steady_state_resistance_below_low", "steady_state_resistance_high",
        "steady_state_resistance_low", "min_input_noise_width", "max_input_noise_width",
        "hyperbolic_noise_above_high", "hyperbolic_noise_below_low", "hyperbolic_noise_high",
        "hyperbolic_noise_low");
    Ignored("timing", "noise model lost"; "steady_state_resistance_above_high",
        "steady_state_resistance_below_low", "steady_state_resistance_high",
        "steady_state_resistance_low", "tied_off", "steady_state_current_high",
        "steady_state_current_low", "steady_state_current_tristate", "noise_immunity_above_high",
        "noise_immunity_below_low", "noise_immunity_high", "noise_immunity_low",
        "propagated_noise_height_above_high", "propagated_noise_height_below_low",
        "propagated_noise_height_high", "propagated_noise_height_low",
        "propagated_noise_width_above_high", "propagated_noise_width_below_low",
        "propagated_noise_width_high", "propagated_noise_width_low",
        "propagated_noise_peak_time_ratio_above_high", "propagated_noise_peak_time_ratio_below_low",
        "propagated_noise_peak_time_ratio_high", "propagated_noise_peak_time_ratio_low",
        "ccsn_first_stage", "ccsn_last_stage");
    Ignored("steady_state_current_high", "data of a dropped group lost"; "values", "orders",
        "coefs", "domain", "variable_*");
    Ignored("steady_state_current_low", "data of a dropped group lost"; "values", "orders", "coefs",
        "domain", "variable_*");
    Ignored("steady_state_current_tristate", "data of a dropped group lost"; "values", "orders",
        "coefs", "domain", "variable_*");
    Ignored("noise_immunity_above_high", "data of a dropped group lost"; "index_1", "index_2",
        "values", "orders", "coefs", "domain");
    Ignored("noise_immunity_below_low", "data of a dropped group lost"; "index_1", "index_2",
        "values", "orders", "coefs", "domain");
    Ignored("noise_immunity_high", "data of a dropped group lost"; "index_1", "index_2", "values",
        "orders", "coefs", "domain");
    Ignored("noise_immunity_low", "data of a dropped group lost"; "index_1", "index_2", "values",
        "orders", "coefs", "domain");
    Ignored("propagated_noise_height_above_high", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values", "orders", "coefs", "domain", "variable_*");
    Ignored("propagated_noise_height_below_low", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values", "orders", "coefs", "domain", "variable_*");
    Ignored("propagated_noise_height_high", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values", "orders", "coefs", "domain", "variable_*");
    Ignored("propagated_noise_height_low", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values", "orders", "coefs", "domain", "variable_*");
    Ignored("propagated_noise_width_above_high", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values", "orders", "coefs", "domain", "variable_*");
    Ignored("propagated_noise_width_below_low", "data of a dropped group lost"; "index_1",
        "index_2", "index_3", "values", "orders", "coefs", "domain", "variable_*");
    Ignored("propagated_noise_width_high", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values", "orders", "coefs", "domain", "variable_*");
    Ignored("propagated_noise_width_low", "data of a dropped group lost"; "index_1", "index_2",
        "index_3", "values", "orders", "coefs", "domain", "variable_*");
    Ignored("propagated_noise_peak_time_ratio_above_high", "data of a dropped group lost"; "orders",
        "coefs", "domain", "variable_*");
    Ignored("propagated_noise_peak_time_ratio_below_low", "data of a dropped group lost"; "orders",
        "coefs", "domain", "variable_*");
    Ignored("propagated_noise_peak_time_ratio_high", "data of a dropped group lost"; "orders",
        "coefs", "domain", "variable_*");
    Ignored("propagated_noise_peak_time_ratio_low", "data of a dropped group lost"; "orders",
        "coefs", "domain", "variable_*");
    Ignored("hyperbolic_noise_above_high", "data of a dropped group lost"; "height_coefficient",
        "area_coefficient", "width_coefficient");
    Ignored("hyperbolic_noise_below_low", "data of a dropped group lost"; "height_coefficient",
        "area_coefficient", "width_coefficient");
    Ignored("hyperbolic_noise_high", "data of a dropped group lost"; "height_coefficient",
        "area_coefficient", "width_coefficient");
    Ignored("hyperbolic_noise_low", "data of a dropped group lost"; "height_coefficient",
        "area_coefficient", "width_coefficient");
    Ignored("domain", "data of a dropped group lost"; "calc_mode", "variables", "mapping",
        "variable_*", "orders", "coefs", "values");
    Ignored("ccsn_last_stage", "data of a dropped group lost"; "is_needed", "is_inverting",
        "stage_type", "miller_cap_rise", "miller_cap_fall", "related_ccb_node", "dc_current",
        "output_voltage_rise", "output_voltage_fall", "propagated_noise_low",
        "propagated_noise_high", "when", "input_signal_level", "mode");
    Ignored("ccsn_first_stage", "data of a dropped group lost"; "output_signal_level");
    Ignored("input_ccb", "data of a dropped group lost"; "when", "mode", "output_voltage_rise",
        "is_needed", "is_inverting", "stage_type", "miller_cap_rise", "miller_cap_fall",
        "dc_current", "output_voltage_fall", "propagated_noise_low", "propagated_noise_high",
        "output_signal_level");
    Ignored("output_ccb", "data of a dropped group lost"; "when", "mode", "related_ccb_node",
        "output_voltage_rise", "is_needed", "is_inverting", "stage_type", "miller_cap_rise",
        "miller_cap_fall", "dc_current", "output_voltage_fall", "propagated_noise_low",
        "propagated_noise_high", "input_signal_level");
    Ignored("dc_current", "data of a dropped group lost"; "index_1", "index_2");
    Ignored("output_voltage_rise", "data of a dropped group lost"; "vector");
    Ignored("output_voltage_fall", "data of a dropped group lost"; "vector");
    Ignored("propagated_noise_low", "data of a dropped group lost"; "vector");
    Ignored("propagated_noise_high", "data of a dropped group lost"; "vector");
    Ignored("bundle", "pin attribute lost"; "internal_node", "internal_power",
        "inverted_output", "is_isolated", "isolation_enable_condition", "nextstate_type",
        "signal_type");
    Ignored("bus", "pin attribute lost"; "fanout_load", "internal_node", "inverted_output",
        "is_isolated", "isolation_enable_condition", "reference_input", "related_ground_pin",
        "related_power_pin", "retention_condition", "signal_type", "state_function",
        "ccsn_last_stage");
    Ignored("receiver_capacitance", "data of a dropped group lost"; "when", "mode", "char_when",
        "active_input_ccb");
    Ignored("receiver_capacitance1_rise", "data of a dropped group lost"; "index_1", "index_2",
        "values");
    Ignored("receiver_capacitance2_rise", "data of a dropped group lost"; "values");
    Ignored("receiver_capacitance2_fall", "data of a dropped group lost"; "values", "index_1",
        "index_2");
    Ignored("receiver_capacitance_rise", "data of a dropped group lost"; "segment");
    Ignored("ccs_retain_rise", "data of a dropped group lost"; "vector");
    Ignored("ccs_retain_fall", "data of a dropped group lost"; "vector");
    Ignored("output_current_rise", "data of a dropped group lost"; "vector");
    Ignored("retain_rise_slew", "data of a dropped group lost"; "index_1", "index_2", "values");
    Ignored("retain_fall_slew", "data of a dropped group lost"; "values");
    Ignored("total_capacitance", "data of a dropped group lost"; "value");
    Ignored("em_lut_template", "data of a dropped group lost"; "domain");
    Ignored("em_max_toggle_rate", "data of a dropped group lost"; "domain", "values");
    Ignored("test_cell", "data of a dropped group lost"; "bus", "bundle");
    Ignored("clock_condition", "data of a dropped group lost"; "condition");
    Ignored("mode_definition", "data of a dropped group lost"; "mutually_exclusive_mode_values",
        "initial_mode");
    Ignored("pg_setting_value", "data of a dropped group lost"; "pg_active_state");
    Ignored("max_cap", "data of a dropped group lost"; "index_1", "values");
    Ignored("max_trans", "data of a dropped group lost"; "index_1", "index_2", "values");
    Ignored("maxtrans_lut_template", "data of a dropped group lost"; "variable_3", "index_3");
    Ignored("compact_lut_template", "data of a dropped group lost"; "index_4", "variable_4");
    Ignored("pin_based_variation", "variation data lost"; "va_parameters", "nominal_va_values",
        "when", "va_receiver_capacitance1_rise", "va_receiver_capacitance2_rise",
        "va_receiver_capacitance1_fall", "va_receiver_capacitance2_fall");
    Ignored("timing_based_variation", "variation data lost"; "va_receiver_capacitance1_rise",
        "va_receiver_capacitance2_rise", "va_receiver_capacitance1_fall",
        "va_receiver_capacitance2_fall");
    Ignored("va_receiver_capacitance1_rise", "variation data lost"; "values");
    Ignored("va_receiver_capacitance2_rise", "variation data lost"; "values");
    Ignored("va_receiver_capacitance1_fall", "variation data lost"; "values");
    Ignored("va_receiver_capacitance2_fall", "variation data lost"; "values");
    Ignored("va_compact_ccs_rise", "variation data lost"; "values", "base_curves_group");
    Ignored("va_compact_ccs_fall", "variation data lost"; "values", "base_curves_group");
    Ignored("va_compact_ccs_retain_rise", "variation data lost"; "values");
    Ignored("va_compact_ccs_retain_fall", "variation data lost"; "values");
    Ignored("va_rise_constraint", "variation data lost"; "values");
    Ignored("va_fall_constraint", "variation data lost"; "values");
    Ignored("timing", "variation data lost"; "ocv_arc_depth");
    Error("timing", "bus timing arcs are not supported"; "related_bus_equivalent",
        "related_bus_pins");
    Error("timing", "linear and piecewise delay models are not supported, only table_lookup is";
        "intrinsic_rise", "intrinsic_fall", "rise_delay_intercept", "fall_delay_intercept",
        "rise_pin_resistance", "fall_pin_resistance");
    // `rise_propagation` and `fall_propagation` are delay tables of the arc (UG1 p237, Method 2:
    // transition delay as a term of the total cell delay) and take the place of `cell_rise` and
    // `cell_fall`; skipping them would drop the arc delay.
    Error("timing", "propagation tables carry the arc delay in place of cell_rise and cell_fall, \
        which the reader does not support"; "rise_propagation", "fall_propagation");
    Error("rise_propagation", "propagation tables are not supported"; "fall_propagation", "index_1", "index_2",
        "index_3", "values");
    Error("fall_propagation", "propagation tables are not supported"; "index_1", "index_2",
        "index_3", "values");
    Error("table", "polynomial tables are not supported, only table_lookup is"; "orders", "coefs",
        "variable_*");
    Ignored("timing", "timing attribute lost"; "wave_rise_timing_interval",
        "wave_fall_timing_interval");
    Ignored("receiver_capacitance1_fall", "data of a dropped group lost"; "index_1", "index_2");
    Ignored("memory", "data of a dropped group lost"; "type", "address_width", "word_width");
    Ignored("library", "the resistance unit is not used"; "resistance_unit");
    Ignored("bus", "memory model data lost"; "memory_write", "memory_read");
    Ignored("memory_write", "data of a dropped group lost"; "address", "clocked_on");
    Ignored("memory_read", "data of a dropped group lost"; "address");
    Ignored("gate_leakage", "data of a dropped group lost"; "one_value", "zero_value");
    Ignored("lut_values", "data of a dropped group lost"; "index_1", "values");
    Ignored("cell", "memory description lost"; "memory");
    // First groups of files that are not logic libraries: a physical library (User Guide
    // Volume 2) is rejected as a whole with `LIB0010` and not inventoried.
    Error("top", "physical library construct, rejected with its file"; "phys_library",
        "physical_library");
};

/// Finds the row for `name` inside `context`, honouring `prefix*` rows. A `bus` or `bundle`
/// group takes every simple attribute and group of a `pin` group (Reference Manual R-2020.09,
/// p129-130 and p136-138), so a name with no row of its own in those contexts takes the row of `pin`.
#[must_use]
pub fn find(context: &str, name: &str) -> Option<&'static Construct> {
    sc_format::coverage::lookup(CONSTRUCTS, context, name).or_else(|| {
        matches!(context, "bus" | "bundle")
            .then(|| sc_format::coverage::lookup(CONSTRUCTS, "pin", name))
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_format::coverage::Support;

    fn support(ctx: &str, name: &str) -> Support {
        find(ctx, name)
            .unwrap_or_else(|| panic!("no row for {ctx} {name}"))
            .support
    }

    #[test]
    fn constructs_new_to_the_inventory_are_classified() {
        for (ctx, name) in [
            ("library", "altitude_unit"),
            ("library", "soft_error_rate_confidence"),
            ("library", "default_soft_error_rate"),
            ("library", "soft_error_rate_template"),
            ("cell", "physical_variant_cells"),
            ("cell", "soft_error_rate"),
            ("lu_table_template", "variable_4"),
            ("pin", "driver_waveform_rise"),
            ("pin", "driver_waveform_fall"),
            ("pin", "is_unconnected"),
            ("pin", "max_input_delta_overdrive_high"),
            ("pin", "max_input_delta_underdrive_high"),
            ("pin", "pull_up_function"),
            ("pin", "pull_down_function"),
            ("pin", "bus_hold_function"),
            ("pin", "open_drain_function"),
            ("pin", "open_source_function"),
            ("pin", "resistive_function"),
            ("pin", "resistive_0_function"),
            ("pin", "resistive_1_function"),
            ("timing", "wave_rise_sampling_index"),
            ("timing", "wave_fall_sampling_index"),
            ("timing", "ocv_std_dev_cell_rise"),
            ("timing", "ocv_std_dev_retain_fall_slew"),
            ("timing", "ocv_skewness_retaining_rise"),
            ("timing", "ocv_skewness_retain_fall_slew"),
            ("timing_based_variation", "va_compact_ccs_retain_rise"),
            ("timing_based_variation", "va_compact_ccs_retain_fall"),
            ("receiver_capacitance", "char_when_fall"),
            ("receiver_capacitance", "char_when_rise"),
            ("timing", "char_when"),
            ("timing", "char_when_rise"),
            ("timing", "char_when_fall"),
            ("ccsn_first_stage", "related_ccb_node"),
            ("electromigration", "lifetime_profile"),
            ("compact_ccs_retain_rise", "index_3"),
            ("compact_ccs_rise", "values"),
            ("poly_template", "variable_1_range"),
            ("library", "power_supply"),
            ("library", "k_temp_nochange_fall"),
            ("cell", "memory"),
            ("cell", "is_tap_cell"),
            ("ff", "power_down_function"),
            ("timing", "steady_state_current_high"),
            ("timing", "tied_off"),
            ("timing", "noise_immunity_low"),
            ("timing", "propagated_noise_width_high"),
            ("timing", "ccsn_last_stage"),
            ("pin", "hyperbolic_noise_high"),
            ("pin", "min_input_noise_width"),
            ("ccsn_last_stage", "when"),
            ("input_ccb", "is_needed"),
            ("noise_immunity_high", "values"),
            ("domain", "variable_3_range"),
            ("gate_leakage", "one_value"),
        ] {
            assert_eq!(support(ctx, name), Support::Ignored, "{ctx} {name}");
        }
        for (ctx, name) in [
            ("library", "model"),
            ("model", "cell_name"),
            ("pin", "input_signal_swing"),
            ("pin", "output_signal_swing"),
            ("pin", "pin_capacitance"),
            ("library", "scaled_cell"),
            ("cell", "include_file"),
            ("timing", "intrinsic_rise"),
            ("timing", "related_bus_pins"),
            ("table", "orders"),
            ("table", "variable_2_range"),
            ("top", "phys_library"),
            ("top", "physical_library"),
        ] {
            assert_eq!(support(ctx, name), Support::Error, "{ctx} {name}");
        }
    }

    #[test]
    fn every_ignored_or_error_row_has_a_note() {
        for c in CONSTRUCTS
            .iter()
            .filter(|c| c.support != Support::Supported)
        {
            assert!(!c.note.is_empty(), "{} {} needs a note", c.context, c.name);
        }
    }
}
