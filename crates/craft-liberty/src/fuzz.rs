//! Fuzz entry points and seed snippets for the Liberty reader.
//!
//! Each entry point runs the reader and asserts that every diagnostic span is in bounds. The
//! reader never panics otherwise. The `fuzz/` crate (cargo-fuzz) and the bounded proptest
//! runs in this module both call these functions.

use craft_api::diag::{Diagnostic, Location};
use craft_format::Span;

/// Small valid Liberty snippets that cover every supported construct.
pub const SEEDS_LIBERTY: &[&str] = &[
    r#"
library (tiny) {
  time_unit : "1ns";
  capacitive_load_unit (1, pf);
  delay_model : table_lookup;
  input_threshold_pct_rise : 50;
  input_threshold_pct_fall : 50;
  output_threshold_pct_rise : 50;
  output_threshold_pct_fall : 50;
  slew_lower_threshold_pct_rise : 20;
  slew_lower_threshold_pct_fall : 20;
  slew_upper_threshold_pct_rise : 80;
  slew_upper_threshold_pct_fall : 80;
  slew_derate_from_library : 1.0;
  default_max_transition : 1.5;
  default_max_capacitance : 0.5;
  default_max_fanout : 8;
  default_fanout_load : 1;
  wire_load (small) {
    area : 0.5;
    capacitance : 1.2;
    resistance : 0.001;
    slope : 0.186;
    fanout_length (1, 1.68);
    fanout_length (2, 2.5);
  }
  wire_load_selection (sel) {
    wire_load_from_area (0, 100, small);
  }
  default_wire_load : "small";
  default_wire_load_mode : top;
  pulling_resistance_unit : "1kohm";
  nom_voltage : 1.8;
  nom_temperature : 25;
  default_cell_leakage_power : 0.0;
  leakage_power_unit : "1nW";
  power_lut_template (pw_1) {
    variable_1 : input_transition_time;
    variable_2 : total_output_net_capacitance;
    index_1 ("0.01, 0.1");
    index_2 ("0.001, 0.01");
  }
  power_lut_template (pw_3) {
    variable_1 : input_transition_time;
    variable_2 : total_output_net_capacitance;
    variable_3 : input_transition_time;
    index_1 ("0.01, 0.1");
    index_2 ("0.001, 0.01");
    index_3 ("1, 2");
  }
  lu_table_template (tmpl_2x2) {
    variable_1 : input_net_transition;
    variable_2 : total_output_net_capacitance;
    index_1 ("0.01, 0.1");
    index_2 ("0.001, 0.01");
  }
  cell (INV_X1) {
    area : 3.75;
    cell_footprint : "inv";
    dont_use : false;
    cell_leakage_power : 0.0053;
    leakage_power () {
      value : 0.0104;
      when : "A";
      related_pg_pin : VDD;
    }
    pg_pin (VDD) {
      pg_type : primary_power;
    }
    pin (A) {
      direction : input;
      capacitance : 0.0023;
      rise_capacitance : 0.0024;
      fall_capacitance : 0.0022;
      max_transition : 1.5;
      fanout_load : 2;
      input_threshold_pct_rise : 45;
      input_threshold_pct_fall : 55;
      slew_lower_threshold_pct_rise : 25;
      slew_lower_threshold_pct_fall : 25;
      slew_upper_threshold_pct_rise : 75;
      slew_upper_threshold_pct_fall : 75;
      clock : "false";
    }
    pin (Y) {
      direction : output;
      function : "!A";
      three_state : "!A";
      max_capacitance : 0.1;
      max_fanout : 4;
      internal_power () {
        related_pin : "A";
        when : "B";
        related_pg_pin : VDD;
        rise_power (pw_1) {
          index_1 ("0.01, 0.1");
          index_2 ("0.001, 0.01");
          values ("0.1, 0.2", "0.3, 0.4");
        }
        fall_power (pw_1) {
          values ("0.1, 0.2", "0.3, 0.4");
        }
        power (pw_1) {
          values ("0.1, 0.2", "0.3, 0.4");
        }
      }
      internal_power () {
        power (pw_3) {
          index_1 ("0.01, 0.1");
          index_2 ("0.001, 0.01");
          index_3 ("1, 2");
          values ("1, 2", "3, 4", "5, 6", "7, 8");
        }
      }
      timing () {
        related_pin : "A";
        timing_type : combinational;
        timing_sense : negative_unate;
        when : "B";
        cell_rise (tmpl_2x2) {
          index_1 ("0.01, 0.1");
          index_2 ("0.001, 0.01");
          values ("0.1, 0.2", \
                  "0.3, 0.4");
        }
        cell_fall (tmpl_2x2) {
          values ("0.1, 0.2", "0.3, 0.4");
        }
        rise_transition (tmpl_2x2) {
          values ("0.1, 0.2", "0.3, 0.4");
        }
        fall_transition (tmpl_2x2) {
          values ("0.1, 0.2", "0.3, 0.4");
        }
      }
    }
  }
}
"#,
    r#"
library (seq) {
  time_unit : "1ps";
  capacitive_load_unit (1, ff);
  /* a comment */
  cell (DFF) {
    area : 20;
    ff (IQ, IQN) {
      clocked_on : "CLK";
      clocked_on_also : "CLK";
      next_state : "D";
      clear : "!R";
      preset : "!S";
      clear_preset_var1 : H;
      clear_preset_var2 : L;
    }
    pin (D) { direction : input; capacitance : 1; signal_type : "test_scan_in"; }
    pin (CLK) { direction : input; clock : "true"; capacitance : 1; }
    pin (Q) {
      direction : output;
      function : "IQ";
      timing () {
        related_pin : "CLK";
        rise_constraint (t) { values ("1, 2"); }
        fall_constraint (t) { values ("1, 2"); }
      }
    }
    test_cell () {
      ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; }
      pin (D) { direction : input; signal_type : "test_scan_in"; }
      pin (Q) { direction : output; function : "IQ"; signal_type : "test_scan_out"; }
    }
  }
  cell (LAT) {
    area : 10;
    latch (IQ, IQN) {
      enable : "G";
      enable_also : "G";
      data_in : "D";
      clear : "!R";
      preset : "!S";
    }
  }
  cell (ICG) {
    area : 10;
    clock_gating_integrated_cell : "latch_posedge_precontrol_obs";
    is_clock_gating_cell : true;
    pin (CLK) { direction : input; capacitance : 1; clock_gate_clock_pin : true; }
    pin (EN) { direction : input; capacitance : 1; clock_gate_enable_pin : true; }
    pin (TE) { direction : input; capacitance : 1; clock_gate_test_pin : true; }
    pin (OBS) { direction : output; clock_gate_obs_pin : true; }
    pin (GCLK) { direction : output; clock_gate_out_pin : true; }
  }
  cell (ISO) {
    area : 5;
    is_isolation_cell : true;
    is_clock_isolation_cell : false;
    is_level_shifter : true;
    level_shifter_type : HL_LH;
    always_on : true;
    retention_cell : "style";
    switch_cell_type : coarse_grain;
    pg_pin (VBK) { pg_type : backup_power; }
  }
}
"#,
    r#"
library (buses) {
  delay_model : table_lookup;
  bus_naming_style : "%s[%d]";
  type (data) {
    base_type : array;
    data_type : bit;
    bit_width : 4;
    bit_from : 3;
    bit_to : 0;
    downto : true;
  }
  cell (RAM) {
    bus_naming_style : "%s_%d";
    type (addr) { base_type : array; data_type : bit; bit_width : 2; bit_from : 1; bit_to : 0; }
    bus (d) {
      bus_type : data;
      direction : input;
      capacitance : 0.01;
      clock : false;
      function : "x";
      pin (d[1:0]) { capacitance : 0.02; }
      timing () {
        related_pin : "clk";
        timing_type : setup_rising;
      }
    }
    bundle (b) {
      members (b0, b1);
      direction : output;
      capacitance : 0.01;
      function : "y";
      pin (b0) { capacitance : 0.03; }
      timing () { related_pin : "clk"; }
    }
    pin (clk) { direction : input; clock : true; }
  }
}
"#,
    r#"
library (pads) {
  delay_model : table_lookup;
  voltage_unit : "1V";
  current_unit : "1mA";
  define_cell_area (bond_pads, pad_slots);
  define_cell_area (pad_drivers, pad_driver_sites);
  voltage_map (VDDIO, 3.3);
  voltage_map (VSSIO, 0);
  input_voltage (PADIN) { vil : 0.8; vih : 2.4; vimin : 0; vimax : 3.6; }
  output_voltage (PADOUT) { vol : 0.3; voh : 3.0; vomin : 0; vomax : 3.6; }
  cell (OUTPAD) {
    area : 100;
    pad_cell : true;
    dont_touch : true;
    bond_pads : 1;
    pad_drivers : 2;
    pg_pin (VDDIO) { voltage_name : VDDIO; pg_type : primary_power; is_pad : false; }
    pin (PAD) {
      direction : output;
      is_pad : true;
      drive_current : 4;
      output_voltage : PADOUT;
      related_power_pin : VDDIO;
      related_ground_pin : VSSIO;
    }
    pin (C2P) { direction : input; input_voltage : PADIN; }
  }
  cell (FILL) { area : 10; pad_cell : true; is_filler_cell : true; }
}
"#,
    r#"
library (lowpower) {
  delay_model : table_lookup;
  default_operating_conditions : worst;
  operating_conditions (worst) {
    calc_mode : worst;
    process : 1.5;
    process_label : "ss";
    temperature : 70;
    voltage : 4.75;
    tree_type : worst_case_tree;
  }
  power_supply () {
    default_power_rail : VDD0;
    power_rail (VDD1, 5.0);
    power_rail (VDD2, 3.3);
  }
  voltage_state_range_list (VDD) {
    voltage_state_range (normal, 0.81, 0.9, 0.99);
    voltage_state_range (under_drive, 0.665, 0.77);
    voltage_state_range (on, 0.7);
  }
  pg_current_template (my_template) {
    variable_1 : input_net_transition;
    variable_2 : total_output_net_capacitance;
    variable_3 : total_output_net_capacitance;
    variable_4 : time;
    index_1 ("100.0000, 200.0000");
    index_2 ("0.0, 0.0");
    index_3 ("0.0, 0.0");
    index_4 ("0.0, 0.0");
  }
  cell (ret) {
    retention_cell : my_style;
    is_macro_cell : true;
    is_decap_cell : false;
    is_tap_cell : true;
    power_cell_type : macro;
    power_gating_cell : "gate";
    antenna_diode_type : power_and_ground;
    input_voltage_range (1.0, 2.0);
    output_voltage_range ("1.0, 2.5");
    pg_pin (VDD) {
      pg_type : primary_power;
      voltage_name : VDD;
      std_cell_main_rail : true;
      related_bias_pin : VPB;
      permit_power_down : true;
      direction : input;
    }
    pg_pin (VVDD) {
      pg_type : internal_power;
      direction : output;
      switch_function : "CTL";
      pg_function : "VDD * !CTL";
    }
    dc_current (ivt1) {
      related_switch_pin : CTL;
      related_pg_pin : VDD;
      related_internal_pg_pin : VVDD;
      index_1 ("0.1, 0.2");
      index_2 ("0.3, 0.4");
      values ("1, 2, 3, 4");
    }
    retention_condition () {
      power_down_function : "!VDD+VSS";
      required_condition : "!CK * !RET";
    }
    ff ("IQ", "IQN") {
      clocked_on : "CK";
      next_state : "D";
      power_down_function : "!VDD";
    }
    pin (SAVE) {
      direction : input;
      retention_pin (save, 1);
      save_action : R;
      restore_action : F;
      always_on : true;
      power_gating_pin ("power_pin_1", 0);
    }
    pin (Q) {
      direction : output;
      function : "IQ";
      input_signal_level : VDD;
      output_signal_level : VDD1;
      isolation_cell_enable_pin : true;
      isolation_cell_data_pin : false;
      isolation_enable_condition : "en";
      level_shifter_enable_pin : false;
      level_shifter_data_pin : true;
      input_voltage_range (0.5, 1.0);
      output_voltage_range (0.5, 1.2);
      std_cell_main_rail : false;
      antenna_diode_type : ground;
      permit_power_down : false;
      alive_during_power_up : true;
      alive_during_partial_power_down : false;
      related_bias_pin : VNB;
      power_down_function : "!VDD + VSS";
      pg_function : "VDD";
      switch_function : "CTL";
    }
    bus (B) {
      bus_type : t;
      direction : output;
      related_power_pin : VDD;
      related_ground_pin : VSS;
      isolation_enable_condition : "en";
    }
  }
}
"#,
    r#"
library (ccs) {
  delay_model : table_lookup;
  output_current_template (cct) {
    variable_1 : input_net_transition;
    variable_2 : total_output_net_capacitance;
    variable_3 : time;
    index_1 ("0.1, 0.2");
    index_2 ("1, 2");
    index_3 ("1, 2, 3");
  }
  lu_table_template (rcv) {
    variable_1 : input_net_transition;
    index_1 ("0.1, 0.2");
  }
  base_curves (bc) {
    base_curve_type : ccs_timing_half_curve;
    curve_x ("0.2, 0.5, 0.8");
    curve_y (1, "0.8, 0.5, 0.2");
  }
  compact_lut_template (clt) {
    base_curves_group : bc;
    variable_1 : input_net_transition;
    variable_2 : total_output_net_capacitance;
    variable_3 : curve_parameters;
    index_1 ("0.1");
    index_2 ("1");
    index_3 ("init_current, peak_current");
  }
  cell (c) {
    pin (a) {
      direction : input;
      receiver_capacitance () {
        when : "!b";
        char_when : "b";
        char_when_rise : "b";
        char_when_fall : "b";
        mode (rw, read);
        receiver_capacitance1_rise (rcv) { index_1 ("0.1, 0.2"); values ("1, 2"); }
        receiver_capacitance1_fall (rcv) { values ("1, 2"); }
        receiver_capacitance2_rise (rcv) { values ("1, 2"); }
        receiver_capacitance2_fall () { index_1 ("0.1"); index_2 ("1"); values ("1"); }
      }
    }
    pin (z) {
      direction : output;
      timing () {
        related_pin : "a";
        receiver_capacitance1_rise (rcv) { values ("1, 2"); }
        receiver_capacitance () { receiver_capacitance2_fall (rcv) { values ("1, 2"); } }
        output_current_rise () {
          vector (cct) {
            reference_time : 0.05;
            index_1 ("0.1");
            index_2 ("1");
            index_3 ("1, 2, 3");
            values ("1, 2, 3");
          }
        }
        output_current_fall () {
          vector (cct) { values ("1, 2, 3"); }
        }
        compact_ccs_rise (clt) {
          base_curves_group : "bc";
          values ("0.1, 0.5", "0.2, 0.6");
        }
        compact_ccs_fall (clt) { values ("0.1, 0.5"); }
        compact_ccs_retain_rise (clt) {
          base_curves_group : "bc";
          index_1 ("0.1");
          index_2 ("1");
          index_3 ("init_current, peak_current");
          values ("0.1, 0.5");
        }
        compact_ccs_retain_fall (clt) { values ("0.1, 0.5"); }
      }
    }
  }
}
"#,
    r#"
library (ccs_noise_power) {
  delay_model : table_lookup;
  dc_current_template (dct) {
    variable_1 : input_voltage;
    variable_2 : output_voltage;
    variable_3 : time;
    index_1 ("0, 1");
    index_2 ("0, 1");
    index_3 ("0, 1");
  }
  pg_current_template (pgt) {
    variable_1 : input_net_transition;
    variable_2 : total_output_net_capacitance;
    variable_3 : time;
    index_1 ("0.1, 0.2");
    index_2 ("1, 2");
    index_3 ("0, 1, 2");
  }
  lu_table_template (vt) {
    variable_1 : pg_voltage;
    index_1 ("0.8, 1.0");
  }
  cell (c) {
    pg_pin (vdd) { pg_type : primary_power; voltage_name : vdd; }
    pin (a) {
      direction : input;
      ccsn_first_stage () {
        is_needed : true;
        is_inverting : true;
        is_pass_gate : false;
        stage_type : pull_up;
        miller_cap_rise : 0.5;
        miller_cap_fall : 0.4;
        related_ccb_node : "n1";
        when : "b";
        mode (rw, read);
        output_signal_level : vdd;
        dc_current (dct) { index_1 ("0, 1"); index_2 ("0, 1"); values ("1, 2, 3, 4"); }
        output_voltage_rise () {
          vector (ovt) { index_1 (0.1); index_2 (1); index_3 ("1, 2"); values ("0.1, 0.2"); }
        }
        output_voltage_fall () {
          vector (ovt) { values ("0.1, 0.2"); }
        }
        propagated_noise_low () {
          vector (pnt) { index_1 (0.1); index_2 (0.2); index_3 (1); index_4 ("1, 2"); values ("0.1, 0.2"); }
        }
        propagated_noise_high () {
          vector (pnt) { values ("0.1, 0.2"); }
        }
      }
    }
    bus (d) {
      ccsn_last_stage () { is_needed : false; }
    }
    pin (z) {
      direction : output;
      ccsn_last_stage () {
        is_needed : true;
        is_inverting : false;
        stage_type : both;
        miller_cap_rise : 0.5;
        miller_cap_fall : 0.4;
        related_ccb_node : "n2";
        when : "b";
        mode (rw, read);
        input_signal_level : vdd;
        dc_current (dct) { values ("1, 2"); }
        output_voltage_rise () { vector (ovt) { values ("0.1"); } }
        output_voltage_fall () { vector (ovt) { values ("0.1"); } }
        propagated_noise_low () { vector (pnt) { values ("0.1"); } }
        propagated_noise_high () { vector (pnt) { values ("0.1"); } }
      }
      timing () {
        related_pin : "a";
        ccsn_first_stage () { is_needed : true; }
        ccsn_last_stage () { is_needed : true; }
      }
    }
    dynamic_current () {
      when : "a";
      related_inputs : "a";
      related_outputs : "z";
      typical_capacitances ("1.5");
      switching_group () {
        input_switching_condition (rise);
        output_switching_condition (rise, fall);
        min_input_switching_count : 1;
        max_input_switching_count : 2;
        pg_current (vdd) {
          vector (pgt) {
            reference_time : 0.05;
            index_output : "z";
            index_1 (0.1);
            index_2 (1);
            index_3 (1);
            index_4 ("1, 2");
            values ("1, 2");
          }
          compact_ccs_power (pgt) {
            base_curves_group : "bc";
            index_output : "z";
            index_1 ("0.1, 0.2");
            index_2 ("1");
            index_3 ("1");
            index_4 ("init_time, init_current");
            values ("0.1, 0.5", "0.2, 0.6");
          }
        }
      }
    }
    intrinsic_parasitic () {
      when : "a";
      reference_pg_pin : vdd;
      mode (rw, read);
      intrinsic_capacitance (vdd) {
        value : 0.1;
        reference_pg_pin : vdd;
        lut_values (vt) { index_1 ("0.8, 1.0"); values ("0.1, 0.2"); }
      }
      intrinsic_resistance (vdd) {
        related_output : "z";
        value : 5;
        reference_pg_pin : vdd;
        lut_values (vt) { index_1 ("0.8, 1.0"); values ("5, 6"); }
      }
      total_capacitance (vdd) { value : 0.2; }
    }
    leakage_current () {
      when : "a";
      value : 0.1;
      mode (rw, read);
      pg_current (vdd) { value : 0.1; }
      gate_leakage (a) {
        input_low_value : -0.5;
        input_high_value : 0.6;
        zero_value : -0.5;
        one_value : 0.6;
      }
    }
  }
}
"#,
    r#"
library (ocv) {
  delay_model : table_lookup;
  ocv_arc_depth : 1.0;
  default_ocv_derate_group : adv;
  default_ocv_derate_distance_group : dist;
  ocv_table_template (tpl) { variable_1 : path_depth; variable_2 : path_distance; index_1 ("1, 2"); index_2 ("1, 2"); }
  ocv_derate (adv) {
    ocv_derate_factors (tpl) {
      rf_type : rise_and_fall; derate_type : early; path_type : clock_and_data;
      index_1 ("1, 2"); index_2 ("1, 2"); values ("0.9, 0.9", "0.8, 0.8");
    }
  }
  cell (c) {
    ocv_arc_depth : 2.0;
    ocv_derate_group : adv;
    ocv_derate_distance_group : dist;
    ocv_derate (local) {
      ocv_derate_factors (scalar) { rf_type : rise; derate_type : late; path_type : data; values ("1.1"); }
    }
    pin (z) {
      direction : output;
      timing () {
        related_pin : "a";
        ocv_arc_depth : 3.0;
      ocv_sigma_cell_rise (t) { sigma_type : early_and_late; index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_cell_fall (t) { sigma_type : early_and_late; index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_rise_transition (t) { sigma_type : early_and_late; index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_fall_transition (t) { sigma_type : early_and_late; index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_rise_constraint (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_fall_constraint (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_retaining_rise (t) { sigma_type : early_and_late; index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_retaining_fall (t) { sigma_type : early_and_late; index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_retain_rise_slew (t) { sigma_type : early_and_late; index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_sigma_retain_fall_slew (t) { sigma_type : early_and_late; index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_cell_rise (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_cell_fall (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_rise_transition (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_fall_transition (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_rise_constraint (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_fall_constraint (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_retaining_rise (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_retaining_fall (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_retain_rise_slew (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_mean_shift_retain_fall_slew (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_cell_rise (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_cell_fall (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_rise_transition (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_fall_transition (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_rise_constraint (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_fall_constraint (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_retaining_rise (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_retaining_fall (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_retain_rise_slew (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_skewness_retain_fall_slew (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_cell_rise (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_cell_fall (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_rise_transition (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_fall_transition (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_rise_constraint (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_fall_constraint (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_retaining_rise (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_retaining_fall (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_retain_rise_slew (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      ocv_std_dev_retain_fall_slew (t) { index_1 ("0.1, 0.2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2, 3, 4, 5, 6, 7, 8"); }
      }
    }
  }
}
"#,
    r#"
library (sdf) {
  time_unit : "1ns";
  delay_model : table_lookup;
  cell (c) {
    pin (z) { direction : output; function : "a & b";
      timing () {
        related_pin : "a";
        when : "b";
        sdf_cond : "b == 1'b1";
        sdf_cond_start : "b == 1'b1";
        sdf_cond_end : "a == 1'b0";
        sdf_edges : both_edges;
      }
    }
    pin (a) { direction : input;
      min_pulse_width () {
        constraint_high : 0.2;
        constraint_low : 0.3;
        when : "b";
        sdf_cond : "b == 1'b1";
      }
      minimum_period () { constraint : 0.8; when : "b"; sdf_cond : "b == 1'b1"; }
    }
  }
}
"#,
    r"
library (inc) {
  delay_model : table_lookup;
  include_file (cells.lib);
  cell (a) {
    include_file (area.lib);
    pin (p) { direction : input; }
  }
}
",
];

/// The text of the file `cells.lib` of the seeds.
const INCLUDED_CELLS: &str = "cell (inc) { area : 1.0; }";
/// The text of the file `area.lib` of the seeds.
const INCLUDED_AREA: &str = "area : 1.0;";

/// A resolver with the two files the seeds include and no others.
struct SeedIncludes;

impl crate::Includes for SeedIncludes {
    fn open(
        &mut self,
        _from: &std::path::Path,
        name: &str,
    ) -> Result<(std::path::PathBuf, std::sync::Arc<str>), String> {
        let text = match name {
            "cells.lib" => INCLUDED_CELLS,
            "area.lib" => INCLUDED_AREA,
            _ => return Err(format!("`{name}` is not a file of the seeds")),
        };
        Ok((name.into(), text.into()))
    }
}

/// Asserts that every location of every diagnostic is a span inside `0..=len` of its file
/// (`data` has `fuzz.lib`; the two included files have their own lengths).
fn check(diags: &[Diagnostic], len: usize) {
    for d in diags {
        for loc in &d.locations {
            let Location::Span { file, start, end } = loc else {
                panic!("diagnostic {} has a non-span location", d.code().as_str());
            };
            let len = match file.as_str() {
                "cells.lib" => INCLUDED_CELLS.len(),
                "area.lib" => INCLUDED_AREA.len(),
                _ => len,
            };
            assert!(
                start <= end && craft_api::diag::text_index(*end) <= len,
                "diagnostic {} span {start}..{end} is out of bounds for length {len}",
                d.code().as_str()
            );
        }
    }
}

/// Reads `data` as Liberty and checks every diagnostic span.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds.
pub fn liberty(data: &[u8]) {
    match crate::read_with(data, "fuzz.lib", &mut SeedIncludes) {
        Ok((_, diags)) | Err(diags) => check(&diags, data.len()),
    }
}

/// Parses `data` (lossy UTF-8) as a Liberty function expression and checks the error span.
///
/// # Panics
///
/// Only when the error span is out of bounds.
pub fn liberty_expr(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let span = Span::from_range(0, text.len());
    if let Err(d) = crate::expr::parse(&text, span, "fuzz.lib") {
        check(&[d], text.len());
    }
}

#[cfg(test)]
mod tests {
    use craft_format::coverage::{Construct, Support};
    use proptest::prelude::*;

    use super::*;

    const INSERTS: &[&str] = &[
        "{", "}", "(", ")", ";", ":", "\"", "/*", "\\\n", "END", "\n",
    ];

    /// A seed index and up to 8 edits.
    fn mutated(
        seeds: &'static [&'static str],
        inserts: &'static [&'static str],
    ) -> impl Strategy<Value = Vec<u8>> {
        let seeds: Vec<Vec<u8>> = seeds.iter().map(|s| s.as_bytes().to_vec()).collect();
        let edit = (0..5_u8, any::<usize>(), any::<usize>(), any::<u8>());
        (0..seeds.len(), prop::collection::vec(edit, 0..=8)).prop_map(move |(i, edits)| {
            let mut b = seeds[i].clone();
            for (kind, a, c, byte) in edits {
                let pos = if b.is_empty() { 0 } else { a % b.len() };
                match kind {
                    0 if !b.is_empty() => b[pos] ^= byte | 1,
                    1 if !b.is_empty() => {
                        let end = (pos + c % 64).min(b.len());
                        b.drain(pos..end);
                    }
                    2 => b.truncate(pos),
                    _ => {
                        let s = inserts[c % inserts.len()].as_bytes();
                        b.splice(pos..pos, s.iter().copied());
                    }
                }
            }
            b
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]

        #[test]
        fn liberty_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            liberty(&d);
        }

        #[test]
        fn expr_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            liberty_expr(&d);
        }

        #[test]
        fn liberty_mutated_seeds(d in mutated(SEEDS_LIBERTY, INSERTS)) {
            liberty(&d);
        }
    }

    #[test]
    fn seeds_parse_clean() {
        for s in SEEDS_LIBERTY {
            let (_, diags) = crate::read_with(s.as_bytes(), "s.lib", &mut SeedIncludes).unwrap();
            assert!(
                diags.iter().all(|d| d.code() != crate::codes::LIB0006),
                "{diags:?}"
            );
        }
    }

    fn assert_covered(table: &[Construct], seeds: &[&str]) {
        for c in table.iter().filter(|c| c.support == Support::Supported) {
            assert!(
                seeds.iter().any(|s| s.contains(c.name)),
                "no seed uses {} {}",
                c.context,
                c.name
            );
        }
    }

    #[test]
    fn seeds_cover_supported_constructs() {
        assert_covered(crate::constructs::CONSTRUCTS, SEEDS_LIBERTY);
    }
}
