//! Fuzz entry points and seed snippets for the Liberty, LEF, Verilog, SDC, Bookshelf and DEF readers.
//!
//! Each entry point runs a reader and asserts that every diagnostic span is in bounds. The
//! readers never panic otherwise. The `fuzz/` crate (cargo-fuzz) and the bounded proptest
//! runs in this module both call these functions.

use sc_api::diag::{Diagnostic, Location};

use crate::Span;
use crate::verilog::{Conns, Expr, Netlist};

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
    pin (D) { direction : input; capacitance : 1; }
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
];

/// Small valid LEF snippets that cover every supported construct.
pub const SEEDS_LEF: &[&str] = &[
    // The rules of LEF58 properties, MINSIZE, MINIMUMCUT, antenna and non-default rules.
    r#"
VERSION 5.8 ;
LAYER nw
  TYPE MASTERSLICE ;
  PROPERTY LEF58_TYPE "TYPE NWELL ;" ;
END nw
LAYER m1
  TYPE ROUTING ;
  THICKNESS 0.36 ;
  MINSIZE 0.1 0.2 0.15 0.15 ;
  MINIMUMCUT 2 WIDTH 0.5 WITHIN 0.2 FROMABOVE LENGTH 1 WITHIN 2 ;
  MINIMUMCUT 2 WIDTH 0.6 FROMBELOW ;
  ANTENNAMODEL OXIDE2 ;
  ANTENNAAREARATIO 100 ;
  ANTENNADIFFAREARATIO PWL ( ( 0 1 ) ( 1 2 ) ) ;
  ANTENNACUMAREARATIO 200 ;
  ANTENNACUMDIFFAREARATIO 300 ;
  ANTENNAAREAFACTOR 2 DIFFUSEONLY ;
  ANTENNASIDEAREARATIO 10 ;
  ANTENNADIFFSIDEAREARATIO PWL ((0 1) (2 3)) ;
  ANTENNACUMSIDEAREARATIO 20 ;
  ANTENNACUMDIFFSIDEAREARATIO 30 ;
  ANTENNASIDEAREAFACTOR 1.5 ;
  ANTENNACUMROUTINGPLUSCUT ;
  ANTENNAGATEPLUSDIFF 2 ;
  ANTENNAAREAMINUSDIFF 0.5 ;
  ANTENNAAREADIFFREDUCEPWL ( ( 0 1 ) ( 1 0.5 ) ) ;
  PROPERTY LEF58_SPACING "SPACING 0.1 ENDOFLINE 0.2 EXACTWIDTH WRONGDIRSPACING 0.3
    OPPOSITEWIDTH 0.4 WITHIN 0.5 0.6 SAMEMASK ENDPRLSPACING 0.1 PRL 0.2 ENDTOEND 0.3 0.4 0.5
    EXTENSION 0.1 0.2 OTHERENDWIDTH 0.3 MINLENGTH 0.4 TWOSIDES PARALLELEDGE SUBTRACTEOLWIDTH 0.1
    WITHIN 0.2 PRL 0.3 MINLENGTH 0.4 TWOEDGES SAMEMETAL NONEOLCORNERONLY PARALLELSAMEMASK
    ENCLOSECUT BELOW 0.1 CUTSPACING 0.2 ALLCUTS ;
    SPACING 0.1 ENDOFLINE 0.2 WITHIN 0.3 MAXLENGTH 0.4 ENCLOSECUT ABOVE 0.1 CUTSPACING 0.2 ;" ;
  PROPERTY LEF58_EOLKEEPOUT "EOLKEEPOUT 0.1 EXTENSION 0.1 0.2 0.3 EXCEPTWITHIN 0 0.1 CORNERONLY ;" ;
  PROPERTY LEF58_CORNERSPACING "CORNERSPACING CONVEXCORNER SAMEMASK CORNERONLY 0.1 EXCEPTEOL 0.2
    EXCEPTJOGLENGTH 0.3 EDGELENGTH 0.4 INCLUDELSHAPE EXCEPTSAMENET WIDTH 0 SPACING 0.1
    WIDTH 0.2 SPACING 0.2 0.3 ;
    CORNERSPACING CONVEXCORNER CORNERTOCORNER WIDTH 0 SPACING 0.1 ;
    CORNERSPACING CONCAVECORNER MINLENGTH 0.1 EXCEPTNOTCH 0.2 EXCEPTSAMEMETAL WIDTH 0 SPACING 0.1 ;" ;
  PROPERTY LEF58_WIDTHTABLE "WIDTHTABLE 0.1 0.2 WRONGDIRECTION ORTHOGONAL ;" ;
  PROPERTY LEF58_PITCH "PITCH 0.1 0.2 FIRSTLASTPITCH 0.3 ;" ;
  PROPERTY LEF58_RIGHTWAYONGRIDONLY "RIGHTWAYONGRIDONLY CHECKMASK ;" ;
  PROPERTY LEF58_RECTONLY "RECTONLY EXCEPTNONCOREPINS ;" ;
END m1
LAYER v1
  TYPE CUT ;
  PROPERTY LEF58_CUTCLASS "CUTCLASS a WIDTH 0.1 ; CUTCLASS b WIDTH 0.1 LENGTH 0.2 CUTS 2 ;" ;
  PROPERTY LEF58_SPACINGTABLE "SPACINGTABLE ORTHOGONAL WITHIN 0.1 SPACING 0.2 ;
    SPACINGTABLE DEFAULT 0.1 SAMENET LAYER v1 NOSTACK NONZEROENCLOSURE CENTERTOCENTER a TO b
      CENTERANDEDGE NOPRL b TO a PRL 0.1 HORIZONTAL MAXXY a TO b 0.2
      CUTCLASS a SIDE a END b
      a 0.1 - - 0.2 0.3 0.4
      b - - 0.5 0.6 - - ;
    SPACINGTABLE SAMEMETAL CUTCLASS a b a 0.1 0.1 - - ;
    SPACINGTABLE SAMEVIA PRL 0.1 VERTICAL CUTCLASS a a - - ;" ;
  PROPERTY LEF58_ENCLOSURE "ENCLOSURE CUTCLASS a ABOVE EOL 0.1 MINLENGTH 0.2 EOLONLY
      SHORTEDGEONEOL 0.1 0.2 ;
    ENCLOSURE BELOW END 0.1 SIDE 0.2 WIDTH 0.3 EXCEPTEXTRACUT 0.4 PRL ;
    ENCLOSURE 0.1 0.2 WIDTH 0.3 EXCEPTEXTRACUT 0.4 NOSHAREDEDGE ;" ;
  PROPERTY LEF_CDN_TYPE "TYPE HIGHR ;" ;
END v1
LAYER m2
  TYPE ROUTING ;
  PROPERTY LEF_CDN_WIDTHTABLE "WIDTHTABLE 0.1 ;" LEF_CDN_RECTONLY "RECTONLY ;" ;
END m2
NONDEFAULTRULE wide
  HARDSPACING ;
  LAYER m1
    WIDTH 0.2 ;
    SPACING 0.3 ;
    WIREEXTENSION 0.1 ;
  END m1
  USEVIA fixed ;
  USEVIARULE gen ;
  MINCUTS v1 2 ;
END wide
"#,
    // Vias, via rules and every layer rule form.
    r"
VERSION 5.8 ;
LAYER m1
  TYPE ROUTING ;
  SPACING 0.1 ;
  SPACING 0.2 RANGE 0.3 0.4 INFLUENCE 0.5 RANGE 0.6 0.7 ;
  SPACING 0.2 RANGE 0.3 0.4 USELENGTHTHRESHOLD ;
  SPACING 0.2 LENGTHTHRESHOLD 0.9 RANGE 0.1 0.2 ;
  SPACING 0.3 ENDOFLINE 0.2 WITHIN 0.1 PARALLELEDGE 0.4 WITHIN 0.5 TWOEDGES ;
  SPACING 0.1 SAMENET PGONLY ;
  SPACING 0.1 NOTCHLENGTH 0.4 ;
  SPACING 0.1 ENDOFNOTCHWIDTH 0.1 NOTCHSPACING 0.2 NOTCHLENGTH 0.3 ;
  SPACINGTABLE PARALLELRUNLENGTH 0 1
    WIDTH 0 0.1 0.2
    WIDTH 1 0.3 0.4 ;
  SPACINGTABLE INFLUENCE WIDTH 1 WITHIN 2 SPACING 3 ;
  SPACINGTABLE TWOWIDTHS WIDTH 0 0.1 0.2 WIDTH 1 PRL 2 0.3 0.4 ;
  AREA 0.08 ;
  MINWIDTH 0.1 ;
  MAXWIDTH 9 ;
  MINSTEP 0.05 OUTSIDECORNER LENGTHSUM 0.2 ;
  MINSTEP 0.05 MAXEDGES 2 ;
  MINENCLOSEDAREA 0.14 WIDTH 0.5 ;
  MAXIMUMDENSITY 70 ;
  MINIMUMDENSITY 20 ;
  DENSITYCHECKWINDOW 700 600 ;
  DENSITYCHECKSTEP 70 ;
END m1
LAYER v1
  TYPE CUT ;
  SPACING 0.2 CENTERTOCENTER SAMENET ADJACENTCUTS 3 WITHIN 0.3 EXCEPTSAMEPGNET ;
  SPACING 0.2 LAYER m1 STACK ;
  SPACING 0.2 PARALLELOVERLAP ;
  SPACING 0.2 AREA 0.01 ;
  ENCLOSURE BELOW 0.1 0.2 WIDTH 0.3 EXCEPTEXTRACUT 0.4 ;
  ENCLOSURE 0.1 0.2 LENGTH 0.5 ;
  RESISTANCE 4.5 ;
  SPACINGTABLE ORTHOGONAL WITHIN 0.1 SPACING 0.2 ;
END v1
LAYER m2
  TYPE ROUTING ;
END m2
VIA fixed DEFAULT
  RESISTANCE 2 ;
  LAYER v1 ;
    RECT -0.1 -0.1 0.1 0.1 ;
  LAYER m1 ;
    POLYGON 0 0 1 0 1 1 ;
  LAYER m2 ;
    RECT -0.2 -0.2 0.2 0.2 ;
END fixed
VIARULE gen GENERATE DEFAULT
  LAYER m1 ;
    ENCLOSURE 0.1 0.2 ;
    WIDTH 0.1 TO 9 ;
  LAYER m2 ;
    ENCLOSURE 0.3 0.4 ;
  LAYER v1 ;
    RECT -0.1 -0.1 0.1 0.1 ;
    SPACING 0.4 BY 0.5 ;
    RESISTANCE 3 ;
END gen
VIA made
  VIARULE gen ;
  CUTSIZE 0.2 0.2 ;
  LAYERS m1 v1 m2 ;
  CUTSPACING 0.3 0.3 ;
  ENCLOSURE 0.1 0.2 0.3 0.4 ;
  ROWCOL 2 3 ;
  ORIGIN 1 2 ;
  OFFSET 0 0 1 1 ;
  PATTERN 2_F ;
END made
VIARULE list
  LAYER m1 ;
    DIRECTION HORIZONTAL ;
    WIDTH 0.5 TO 1 ;
  LAYER m2 ;
    DIRECTION VERTICAL ;
  VIA fixed ;
END list
END LIBRARY
",
    r#"
VERSION 5.7 ;
BUSBITCHARS "[]";
DIVIDERCHAR "/" ;
UNITS
  TIME NANOSECONDS 1 ;
  CAPACITANCE PICOFARADS 1 ;
  RESISTANCE OHMS 1 ;
  DATABASE MICRONS 1000 ;
END UNITS
MANUFACTURINGGRID 0.005 ;
SITE unit
  CLASS CORE ;
  SYMMETRY Y ;
  SIZE 0.46 BY 2.72 ;
END unit
LAYER met1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  PITCH 0.46 0.34 ;
  OFFSET 0.17 ;
  WIDTH 0.14 ;
  RESISTANCE RPERSQ 0.125 ;
  CAPACITANCE CPERSQDIST 25.7784E-6 ;
  EDGECAPACITANCE 40.567E-6 ;
END met1
LAYER via
  TYPE CUT ;
  RESISTANCE 4.5 ;
END via
END LIBRARY
"#,
    r"
VERSION 5.7 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
MACRO buf
  CLASS CORE ;
  FOREIGN buf_cell 0.1 0.2 FS ;
  ORIGIN 0.1 -0.2 ;
  SIZE 1.38 BY 2.72 ;
  SYMMETRY X Y R90 ;
  SITE unit ;
  PROPERTY sc_abstract modelx ;
  PIN A
    DIRECTION INPUT ;
    USE SIGNAL ;
    ANTENNADIFFAREA 0.4 LAYER met1 ;
    ANTENNAPARTIALMETALAREA 1 ;
    ANTENNAPARTIALMETALSIDEAREA 2 ;
    ANTENNAPARTIALCUTAREA 3 ;
    ANTENNAMODEL OXIDE1 ;
    ANTENNAGATEAREA 0.2 ;
    ANTENNAMAXAREACAR 5 LAYER met1 ;
    ANTENNAMAXSIDEAREACAR 6 LAYER met1 ;
    ANTENNAMAXCUTCAR 7 LAYER met1 ;
    PORT
      LAYER met1 ;
        RECT 0.32 1.075 0.65 1.315 ;
    END
  END A
  PIN Y
    DIRECTION OUTPUT TRISTATE ;
    USE SIGNAL ;
    PORT
      LAYER met1 ;
        RECT 0.72 0.255 1.05 0.885 ;
    END
  END Y
  OBS
    LAYER met1 ;
      RECT 0 0 0.1 0.1 ;
  END
END buf
END LIBRARY
",
    include_str!("../testdata/lef/lef60.lef"),
    r#"
VERSION 6.0 ;
MACRO m
  PIN a
    PORT
      LAYER met1 EXCEPTPGNET SPACING 0.2 ;
        RECT 0 0 1 1 ;
      LAYER met1 DESIGNRULEWIDTH 0.3 NOROUTE ;
        RECT 0 0 1 1 ;
      VIA PROPERTY k "v" MASK 1 0.5 0.5 via1 ;
    END
  END a
  OBS
    VIA PROPERTY k 2 0.5 0.5 via1 ;
  END
  OBSSPACING FULLDRC LAYER met1 ;
  OBSSPACING 0.2 LAYER met2 ;
END m
END LIBRARY
"#,
];

/// Small valid structural Verilog snippets that cover every supported construct.
pub const SEEDS_VERILOG: &[&str] = &[
    r"
`timescale 1ns/1ps
`default_nettype none
// an ANSI module
module m1 (input [3:0] a, input b, output [3:0] y, inout io);
  parameter W = 4;
  localparam V = W * 2 - 1;
  parameter integer T = 2;
  wire [W-1:0] n;
  tri t;
  supply0 gnd;
  supply1 vdd;
  wire w = b;
  assign y = n;
  assign #1 t = vdd;
  nand_cell u1 (.A(a[0]), .B(gnd), .Y(n[0]), .Z());
  inv_cell u2 (.A({a[3:2], 2'b01}), .Y(n[2]));
  buf_cell u3 (.A({2{1'b0}}), .Y({n[3], n[1]}));
  inv_cell u4 (.A(\a[0] ), .Y(implicit_n));
endmodule
`default_nettype wire
",
    r"
/* a non-ANSI module */
(* keep *) macromodule m2 (a, b, y);
  input [3:0] a;
  input b;
  output y;
  wire signed [3:0] s;
  specify
    (a => y) = 1;
  endspecify
  inv_cell u3 (a, y);
  buf_cell u4 (b, , y), u5 (.A(b), .Y(y));
endmodule
",
];

/// Small valid SDC snippets that cover every supported construct.
pub const SEEDS_SDC: &[&str] = &[
    r"
set sdc_version 2.2
current_design top
set_units -time ns -capacitance pF -resistance kOhm -voltage V -current mA -power mW
set per 2.5
set clk_ports [get_ports {clk clk2}]
create_clock -name clk -period $per -waveform {0 1.25} $clk_ports
create_clock -name vclk -period [expr {$per * 2}]
create_clock -name clk3 -period 5 -add [get_ports clk3]
create_generated_clock -name div2 -source [get_ports clk] -divide_by 2 [get_pins u1/q]
create_generated_clock -name mul2 -source [get_ports clk] -master_clock clk -multiply_by 2 -invert -add [get_pins u2/q]
create_generated_clock -name edg -source [get_ports clk] -edges {1 3 5} [get_pins u3/q]
set_clock_latency -source -min -rise 0.1 [get_clocks clk]
set_clock_latency -max -fall -early 0.2 [get_clocks clk]
set_clock_latency -late -clock [get_clocks clk] 0.3 [get_ports clk]
set_clock_uncertainty -setup 0.1 [get_clocks clk]
set_clock_uncertainty -hold 0.05 -from [get_clocks clk] -to [get_clocks div2]
set_clock_uncertainty -rise_from [get_clocks clk] -fall_to [get_clocks div2] 0.2
set_clock_uncertainty -fall_from [get_clocks clk] -rise_to [get_clocks div2] 0.2
set_clock_groups -name g1 -asynchronous -group [get_clocks clk] -group [get_clocks div2]
set_clock_groups -logically_exclusive -group {clk} -group {mul2} -allow_paths
set_clock_groups -physically_exclusive -group {clk} -group {edg}
set_clock_transition 0.1 [get_clocks clk]
",
    r"
set_input_delay -clock clk -max 1.0 [all_inputs]
set_input_delay -clock clk -min 0.2 -clock_fall -add_delay [get_ports {a b}]
set_input_delay -clock clk -rise 0.3 [get_ports c]
set_input_delay -clock clk -fall 0.3 [get_ports c]
set_output_delay -clock clk -max 1.0 [all_outputs]
set_output_delay -clock clk -min 0.1 -add_delay [get_ports y]
set_output_delay -clock clk -rise 0.3 [get_ports z]
set_output_delay -clock clk -fall 0.4 [get_ports z]
set_input_delay -clock clk -source_latency_included -network_latency_included -add_delay 0.1 [get_ports a]
set_input_delay -clock clk -reference_pin [get_pins u/CK] -add_delay 0.1 [get_ports b]
set_output_delay -clock clk -source_latency_included -network_latency_included -add_delay 0.1 [get_ports y]
set_output_delay -clock clk -reference_pin [get_pins u/CK] -add_delay 0.1 [get_ports z]
set_load 0.5 [all_outputs]
set_load -min 0.1 -pin_load [get_ports y]
set_load -max 0.2 [get_ports y]
set_load -wire_load 0.3 [get_nets n1]
set_load 0.1 [get_ports [list y z]]
set_driving_cell -lib_cell BUF_X1 -library lib -pin Z -from_pin A -rise -fall -min -max -input_transition_rise 0.1 -input_transition_fall 0.2 [get_ports a]
set_input_transition -rise -min 0.1 [get_ports a]
set_input_transition -fall -max 0.2 [get_ports a]
set_case_analysis 0 [get_ports a]
set_ideal_network -no_propagate [get_ports a]
set_propagated_clock [get_clocks clk]
set_false_path -from [get_ports a] -to [get_ports y]
set_false_path -setup -rise_to [get_pins r1/D] -through [get_pins u1/Z]
set_false_path -hold -fall_to [get_pins r2/D]
set_multicycle_path 2 -setup -start -from [get_clocks clk] -to [get_clocks div2]
set_multicycle_path 1 -hold -end -rise_to [get_pins r1/D] -through [get_cells u1]
set_max_delay 3.0 -from [all_registers -clock clk -data_pins] -to [all_registers -output_pins]
set_false_path -from [all_registers -rise_clock clk -fall_clock {div2 clk} -clock_pins]
set_max_delay 3.0 -fall_to [get_pins r2/D] -through [all_registers -cells] -through [all_registers -clock_pins]
set_max_delay 1.0 -from [get_ports -regexp -nocase -hierarchical -quiet {a.*}] -to [get_pins -quiet {u*/Z}]
set_output_delay -clock clk -clock_fall -max 0.5 [get_ports y]
set_multicycle_path 1 -setup -fall_to [get_pins r2/D]
set_max_delay 2.0 -rise_to [get_pins r1/D]
set_max_delay 2.0 -from [get_pins -regexp -nocase -hierarchical {u.*/Z}] -to [get_cells -regexp -nocase -hierarchical {r.*}]
set_max_delay 2.0 -from [get_nets -regexp -nocase -hierarchical {n.*}] -to [get_clocks -regexp -nocase -hierarchical {c.*}]
set_max_fanout 4 [get_ports a]
set_max_transition -clock_path -data_path -rise -fall 0.5 [current_design]
set_max_capacitance -clock_path -data_path 0.5 [get_ports a]
set_hierarchy_separator .
set names [list u1.a {u1.b}]
set_false_path -from [get_pins -hsc | {u1|r1|D}] -to [get_cells $names]
set_false_path -from [get_nets -hsc @ {u1@n1}] -to [all_registers -hsc ^ -cells]
current_instance u1
set_false_path -through [get_pins {r1.D}] -to [get_nets n1]
current_instance [get_cells u2]
current_instance
set_hierarchy_separator /
set_false_path -to [get_cells [list u1/r1 u2/r2]]
",
    r"
set data_inputs [get_ports -quiet extra_i]
if {[sizeof_collection $data_inputs] == 0} {
  set data_inputs [get_ports a]
} elseif {[sizeof_collection [all_inputs]] > 4 && 1 != 2} {
  set data_inputs [all_inputs]
} else {
  set data_inputs [add_to_collection -unique [get_ports a] [get_ports b]]
}
set both [add_to_collection $data_inputs [all_outputs]]
set_input_delay 1 -clock clk $both
",
    r#"
set vars [get_ports a]
append_to_collection vars [get_ports b]
append_to_collection -unique vars [get_ports a]
set_input_delay 1 -clock clk [get_ports "c $vars"]
set_sense -type clock -negative -clock_leaf -clocks clk [get_pins u1/Y]
set_sense -type data -positive [get_pins u2/Y]
set_sense -stop_propagation [get_pins u3/Y]
set_sense -negative -clocks clk [get_pins u4/Y]
set_clock_sense -stop_propagation -clocks clk [get_pins -leaf -filter {@pin_direction == in} -of_objects [get_nets -segments -of_objects [get_pins u5/Y]]]
set_disable_clock_gating_check [get_cells -filter {@is_sequential} -of_objects u6/Y]
set_load [load_of lib/cell/A] [all_outputs]
set_clock_latency 1 [get_clock clk]
set_false_path -rise_through [get_pins u1/A] -fall_through [get_pins u2/A] -to [get_ports a]
set_multicycle_path 2 -rise_through [get_pins u1/A] -fall_through [get_pins u2/A] -to [get_pins r/D]
set_max_delay 5 -from [all_inputs] -rise_through [get_pins u1/A] -fall_through [get_pins u2/A]
create_clock -name c -add -add -period 5 [get_ports clk]
set_clock_groups -async -group clk
puts "done"
set_dont_touch [get_cells -h u7*]
"#,
];

/// Small valid Bookshelf files that cover every supported construct, keyed by file kind
/// (`aux`, `nodes`, `nets`, `wts`, `pl` or `scl`). A file kind that `.aux` names but the
/// reader does not accept (`.shapes`) has no seed.
pub const SEEDS_BOOKSHELF: &[(&str, &str)] = &[
    (
        "aux",
        "RowBasedPlacement : tiny.nodes tiny.nets tiny.wts tiny.pl tiny.scl\n",
    ),
    (
        "nodes",
        "UCLA nodes 1.0\n# a comment\n\nNumNodes : 4\nNumTerminals : 2\n\
         \ta0\t12\t16\n\ta1\t8\t16\n\tp0\t1\t1\tterminal\n\tp1\t2\t2\tterminal_NI\n",
    ),
    (
        "nets",
        "UCLA nets 1.0\n\nNumNets : 2\nNumPins : 5\n\n\
         NetDegree : 3 n0\n\ta0 O : 0.5 -1\n\ta1 I : -0.5 1.5\n\tp0 B : 0 0\n\
         NetDegree : 2 n1\n\ta1 O\n\tp1 I : 0 0\n",
    ),
    ("wts", "UCLA wts 1.0\n\nn0 1\nn1 2.5\n"),
    (
        "pl",
        "UCLA pl 1.0\n\na0 0 0 : N\na1 12 0 : S\na2 0 16 : E\na3 12 16 : W\n\
         a4 0 32 : FN\na5 12 32 : FS\na6 0 48 : FE\na7 12 48 : FW /PLACED\n\
         p0 100 5 : N /FIXED\np1 0 7.5 : N /FIXED_NI\n",
    ),
    (
        "scl",
        "UCLA scl 1.0\n\nNumRows : 2\n\nCoreRow Horizontal\n  Coordinate : 0\n  Height : 16\n\
         \x20 Sitewidth : 1\n  Sitespacing : 1\n  Siteorient : 1\n  Sitesymmetry : 1\n\
         \x20 SubrowOrigin : 0\tNumSites : 100\nEnd\n\
         CoreRow Horizontal\n  Coordinate : 16\n  Height : 16\n  Sitewidth : 1\n\
         \x20 Sitespacing : 1\n  SubrowOrigin : 0\tNumSites : 100\nEnd\n",
    ),
];

/// Small valid DEF snippets that cover every supported construct.
pub const SEEDS_DEF: &[&str] = &[
    // Routing: vias, the gcell grid, special and regular wiring.
    r"
VERSION 5.8 ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
GCELLGRID X 0 DO 4 STEP 1000 ;
GCELLGRID Y 0 DO 4 STEP 1000 ;
VIAS 2 ;
 - v1 + RECT m1 ( 0 0 ) ( 1 1 ) + RECT c1 ( 0 0 ) ( 1 1 ) + RECT m2 ( 0 0 ) ( 1 1 ) ;
 - v2 + VIARULE r + CUTSIZE 1 1 + LAYERS m1 c1 m2 + CUTSPACING 1 1 + ENCLOSURE 0 0 0 0
   + ROWCOL 1 2 + ORIGIN 0 0 + OFFSET 0 0 0 0 + PATTERN 1_C ;
END VIAS
NONDEFAULTRULES 1 ;
 - ndr + LAYER m1 WIDTH 20 SPACING 40 + LAYER m2 WIDTH 20 ;
END NONDEFAULTRULES
SPECIALNETS 1 ;
 - vdd + ROUTED m1 10 + SHAPE RING ( 0 0 ) ( 10 0 ) v1 NEW m2 10 ( 10 0 5 ) ( 10 10 )
   + FIXED + SHAPE PADRING + RECT m1 ( 0 0 ) ( 1 1 )
   + COVER + SHAPE BLOCKRING + VIA v1 N ( 0 0 ) ( 5 5 )
   + ROUTED m1 0 + SHAPE STRIPE ( 0 0 ) v1 DO 2 BY 2 STEP 5 5
   + ROUTED + SHAPE FOLLOWPIN + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE IOWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE COREWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE BLOCKWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE BLOCKAGEWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE FILLWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE FILLWIREOPC + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE DRCFILL + RECT m1 ( 0 0 ) ( 1 1 ) ;
END SPECIALNETS
NETS 1 ;
 - n + ROUTED m1 ( 0 0 ) ( 10 0 ) v1 ( 10 10 ) NEW m1 ( 5 5 ) RECT ( 0 0 1 1 ) VIRTUAL ( 5 9 )
   + FIXED m1 ( 0 0 ) ( 0 1 ) + COVER m1 ( 0 0 ) ( 0 1 ) + NOSHIELD m1 ( 0 0 ) ( 0 1 )
   + NONDEFAULTRULE ndr + ROUTED m1 TAPER ( 0 0 ) ( 0 1 ) NEW m1 TAPERRULE ndr ( 0 0 ) ( 0 1 ) ;
END NETS
END DESIGN
",
    // A wire width of regular wiring (DEF 6.0).
    r"
VERSION 6.0 ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
NETS 1 ;
 - n + ROUTED m1 ( 0 0 ) WIDTH 5 ( 10 0 ) ;
END NETS
END DESIGN
",
    r#"
VERSION 5.8 ;
DIVIDERCHAR "/" ;
BUSBITCHARS "[]" ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
DIEAREA ( 0 0 ) ( 20000 10000 ) ;
HISTORY a note ;
BEGINEXT "tag"
 free text
ENDEXT
ROW row0 unit 0 0 N DO 10 BY 1 STEP 460 0 ;
ROW row1 unit 0 2720 FS DO 10 BY 1 ;
TRACKS X 230 DO 40 STEP 460 LAYER met1 met2 ;
TRACKS Y 170 DO 30 STEP 340 LAYER met1 ;
COMPONENTS 6 ;
 - u6 BUF + PLACED ( 0 0 ) S ;
 - u5 BUF + PLACED ( 0 0 ) FW ;
 - u1 BUF + PLACED ( 1000 2000 ) N ;
 - u2 BUF + FIXED ( 3000 2000 ) FS ;
 - u3 BUF + COVER ( 0 0 ) E ;
 - u4 BUF + UNPLACED ;
END COMPONENTS
PINS 5 ;
 - a[0] + NET n1 + DIRECTION INPUT + USE SIGNAL
   + LAYER met2 ( 0 0 ) ( 100 100 ) + PLACED ( 500 0 ) W ;
 - y + NET n2 + DIRECTION OUTPUT + USE CLOCK
   + PORT + LAYER met2 ( 0 0 ) ( 100 100 ) + FIXED ( 900 0 ) FN ;
 - t + NET n3 + DIRECTION FEEDTHRU + USE ANALOG + COVER ( 0 0 ) FE ;
 - vdd + NET vdd + SPECIAL + DIRECTION INOUT + USE POWER + FIXED ( 0 0 ) N ;
 - vss + NET vss + SPECIAL + USE GROUND + FIXED ( 0 0 ) N ;
END PINS
NETS 5 ;
 - n1 ( PIN a[0] ) ( u1 A ) + USE SIGNAL ;
 - n2 ( u1 Y ) ( u2 A ) ( u3 A ) + USE RESET
   + ROUTED met1 ( 0 0 ) ( 100 0 ) NEW met2 ( 100 0 ) ( 100 100 ) ;
 - n3 ( u2 Y ) + USE SCAN ;
 - n4 ( u3 Y ) + USE TIEOFF ;
 - n5 ( u4 Y ) + SOURCE NETLIST + PROPERTY p 1 ;
END NETS
GROUPS 1 ;
 - g0 u1 u2* ;
END GROUPS
END DESIGN
"#,
    r#"
VERSION 6.0 ;
BUSBITCHARS "<>" ;
DESIGN other ;
UNITS DISTANCE MICRONS 2000 ;
PROPERTYDEFINITIONS
 COMPONENT p STRING ;
END PROPERTYDEFINITIONS
PINS 1 ;
 - p<1> + NET n + LAYER met2 ( 1000 1000 ) ( 1030 1135 ) + FIXED ;
END PINS
SPECIALNETS 1 ;
 - VDD ( * VDD ) + USE POWER + ROUTED met1 200 ( 0 0 ) ( 1000 0 ) ;
END SPECIALNETS
BLOCKAGES 4 ;
 - LAYER met1 RECT ( 0 0 ) ( 10 10 ) ;
 - PLACEMENT + SOFT 40 RECT ( 0 0 ) ( 10 10 ) RECT ( 20 20 ) ( 30 30 ) ;
 - PLACEMENT + PARTIAL 60 RECT ( 0 0 ) ( 5 5 ) ;
 - PLACEMENT RECT ( 1 1 ) ( 2 2 ) ;
END BLOCKAGES
REGIONS 2 ;
 - r1 ( 0 0 ) ( 100 100 ) + TYPE FENCE ;
 - r2 ( 0 0 ) ( 100 100 ) ( 200 200 ) ( 300 300 ) + TYPE GUIDE ;
END REGIONS
GROUPS 2 ;
 - g1 + COMPONENTS u1 u2 + REGION r1 ;
 - g2 + COMPONENTS u3 u4 + REGION r2 ;
END GROUPS
END DESIGN
"#,
    include_str!("../testdata/def/sky130_60.def"),
    include_str!("../testdata/def/orfs_pins.def"),
];

/// Asserts that every location of every diagnostic is a span inside `0..=len`.
fn check(diags: &[Diagnostic], len: usize) {
    for d in diags {
        for loc in &d.locations {
            let Location::Span { start, end, .. } = loc else {
                panic!("diagnostic {} has a non-span location", d.code().as_str());
            };
            assert!(
                start <= end && *end as usize <= len,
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
    match crate::liberty::read(data, "fuzz.lib") {
        Ok((_, diags)) | Err(diags) => check(&diags, data.len()),
    }
}

/// Reads `data` as LEF and checks every diagnostic span.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds.
pub fn lef(data: &[u8]) {
    match crate::lef::read(data, "fuzz.lef") {
        Ok((_, diags)) | Err(diags) => check(&diags, data.len()),
    }
}

/// Reads `data` as structural Verilog and checks every diagnostic span and every span of the
/// model.
///
/// # Panics
///
/// Only when a span is out of bounds.
pub fn verilog(data: &[u8]) {
    match crate::verilog::read(data, "fuzz.v") {
        Ok((netlist, diags)) => {
            check(&diags, data.len());
            check_netlist(&netlist, data.len());
        }
        Err(diags) => check(&diags, data.len()),
    }
}

fn check_span(s: Span, len: usize) {
    assert!(
        s.start <= s.end && s.end as usize <= len,
        "model span {}..{} is out of bounds for length {len}",
        s.start,
        s.end
    );
}

fn check_expr(e: &Expr, len: usize) {
    match e {
        Expr::Ref { name, .. } => check_span(name.span, len),
        Expr::Const(c) => check_span(c.span, len),
        Expr::Concat(p) | Expr::Repl(_, p) => p.iter().for_each(|e| check_expr(e, len)),
    }
}

fn check_netlist(n: &Netlist, len: usize) {
    for m in &n.modules {
        check_span(m.name.span, len);
        m.ports.iter().for_each(|p| check_span(p.span, len));
        for d in &m.decls {
            d.names.iter().for_each(|p| check_span(p.span, len));
        }
        for i in &m.insts {
            check_span(i.master.span, len);
            check_span(i.name.span, len);
            match &i.conns {
                Conns::Named(c) => {
                    for (pin, e) in c {
                        check_span(pin.span, len);
                        if let Some(e) = e {
                            check_expr(e, len);
                        }
                    }
                }
                Conns::Ordered(c) => c.iter().flatten().for_each(|e| check_expr(e, len)),
            }
        }
        for a in &m.assigns {
            check_expr(&a.lhs, len);
            check_expr(&a.rhs, len);
        }
    }
}

/// Reads `data` as DEF and checks every diagnostic span.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds.
pub fn def(data: &[u8]) {
    match crate::def::read(data, "fuzz.def") {
        Ok((_, diags)) | Err(diags) => check(&diags, data.len()),
    }
}

/// Reads `data` as SDC and checks every diagnostic span, and that every number in the result is
/// finite.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds or a number is not finite.
pub fn sdc(data: &[u8]) {
    match crate::sdc::read(data, "fuzz.sdc") {
        Ok((cmds, diags)) => {
            check(&diags, data.len());
            for c in &cmds {
                assert!(
                    c.at.start <= c.at.end && c.at.end as usize <= data.len(),
                    "command span {}..{} is out of bounds for length {}",
                    c.at.start,
                    c.at.end,
                    data.len()
                );
            }
            // The checkpoint decoder accepts only finite numbers and valid spans, so a round
            // trip checks both.
            let set = sc_db::constraints::Constraints {
                files: vec!["fuzz.sdc".to_owned()],
                file_modes: vec!["default".to_owned()],
                cmds,
            };
            let Ok(bytes) = set.to_bytes() else {
                panic!("the reader built a constraint set that does not encode");
            };
            if let Err(e) = sc_db::constraints::Constraints::from_bytes(&bytes) {
                panic!("the reader built a constraint set the checkpoint refuses: {e}");
            }
        }
        Err(diags) => check(&diags, data.len()),
    }
}

/// Reads `data` as a Bookshelf file and checks every diagnostic span. The first byte picks the
/// file kind (`aux`, `nodes`, `nets`, `wts`, `pl` or `scl`) and the rest is the file.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds.
pub fn bookshelf(data: &[u8]) {
    use crate::bookshelf;

    let Some((&kind, file)) = data.split_first() else {
        return;
    };
    let diags = match kind % 6 {
        0 => bookshelf::read_aux(file, "fuzz.aux").map(|r| r.1),
        1 => bookshelf::read_nodes(file, "fuzz.nodes").map(|r| r.1),
        2 => bookshelf::read_nets(file, "fuzz.nets").map(|r| r.1),
        3 => bookshelf::read_wts(file, "fuzz.wts").map(|r| r.1),
        4 => bookshelf::read_pl(file, "fuzz.pl").map(|r| r.1),
        _ => bookshelf::read_scl(file, "fuzz.scl").map(|r| r.1),
    };
    match diags {
        Ok(d) | Err(d) => check(&d, file.len()),
    }
}

/// The index of a Bookshelf file kind in the first byte of a [`bookshelf`] input.
#[cfg(test)]
fn bookshelf_kind(name: &str) -> u8 {
    match name {
        "aux" => 0,
        "nodes" => 1,
        "nets" => 2,
        "wts" => 3,
        "pl" => 4,
        _ => 5,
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
    if let Err(d) = crate::liberty::expr::parse(&text, span, "fuzz.lib") {
        check(&[d], text.len());
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::coverage::{Construct, Support};
    use crate::{def as def_reader, lef, liberty, sdc, verilog};

    const INSERTS: &[&str] = &[
        "{", "}", "(", ")", ";", ":", "\"", "/*", "\\\n", "END", "\n",
    ];

    const INSERTS_LEF: &[&str] = &[
        "{",
        "}",
        "(",
        ")",
        ";",
        ":",
        "\"",
        "/*",
        "\\\n",
        "END",
        "\n",
        "PROPERTY",
        "SPACING",
        "MASK",
        "VERSION 5.8 ;\n",
    ];

    const INSERTS_DEF: &[&str] = &[
        "{", "}", "(", ")", ";", ":", "\"", "/*", "\\\n", "END", "\n", "+", "-",
    ];

    const INSERTS_VERILOG: &[&str] = &[
        "{",
        "}",
        "(",
        ")",
        ";",
        ":",
        "\"",
        "/*",
        "\\\n",
        "\n",
        "module",
        "endmodule",
        "'b",
        "[",
        "]",
        ".",
        "`",
        "(*",
        "*)",
        "#",
        "=",
        ",",
        "\\",
        "wire",
        "assign",
    ];

    /// A seed index and up to 8 edits.
    fn mutated(
        seeds: &'static [&'static str],
        inserts: &'static [&'static str],
    ) -> impl Strategy<Value = Vec<u8>> {
        mutated_bytes(
            seeds.iter().map(|s| s.as_bytes().to_vec()).collect(),
            inserts,
        )
    }

    /// A Bookshelf input (file kind byte and file) with up to 8 edits of the file.
    fn mutated_bookshelf() -> impl Strategy<Value = Vec<u8>> {
        mutated_bytes(
            SEEDS_BOOKSHELF
                .iter()
                .map(|(kind, text)| {
                    let mut b = vec![bookshelf_kind(kind)];
                    b.extend_from_slice(text.as_bytes());
                    b
                })
                .collect(),
            INSERTS,
        )
    }

    fn mutated_bytes(
        seeds: Vec<Vec<u8>>,
        inserts: &'static [&'static str],
    ) -> impl Strategy<Value = Vec<u8>> {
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

    const SDC_INSERTS: &[&str] = &[
        "{",
        "}",
        "[",
        "]",
        "\"",
        "$",
        "${",
        ";",
        "\n",
        "\\\n",
        "-",
        " -1 ",
        "1e999",
        "expr ",
        "set ",
        "[get_ports ",
        "[expr {1/0}]",
    ];

    /// Mutated SDC seeds: the generic edits plus SDC-shaped inserts.
    fn mutated_sdc() -> impl Strategy<Value = Vec<u8>> {
        let edit = (any::<usize>(), any::<usize>());
        (
            mutated(SEEDS_SDC, SDC_INSERTS),
            prop::collection::vec(edit, 0..=4),
        )
            .prop_map(|(mut b, edits)| {
                for (a, c) in edits {
                    let pos = if b.is_empty() { 0 } else { a % b.len() };
                    let s = SDC_INSERTS[c % SDC_INSERTS.len()].as_bytes();
                    b.splice(pos..pos, s.iter().copied());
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
        fn lef_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            lef(&d);
        }

        #[test]
        fn verilog_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            verilog(&d);
        }

        #[test]
        fn def_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            def(&d);
        }

        #[test]
        fn expr_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            liberty_expr(&d);
        }

        #[test]
        fn sdc_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            super::sdc(&d);
        }

        #[test]
        fn sdc_mutated_seeds(d in mutated_sdc()) {
            super::sdc(&d);
        }

        #[test]
        fn liberty_mutated_seeds(d in mutated(SEEDS_LIBERTY, INSERTS)) {
            liberty(&d);
        }

        #[test]
        fn lef_mutated_seeds(d in mutated(SEEDS_LEF, INSERTS_LEF)) {
            lef(&d);
        }

        #[test]
        fn verilog_mutated_seeds(d in mutated(SEEDS_VERILOG, INSERTS_VERILOG)) {
            verilog(&d);
        }

        #[test]
        fn def_mutated_seeds(d in mutated(SEEDS_DEF, INSERTS_DEF)) {
            def(&d);
        }

        #[test]
        fn bookshelf_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            bookshelf(&d);
        }

        #[test]
        fn bookshelf_mutated_seeds(d in mutated_bookshelf()) {
            bookshelf(&d);
        }
    }

    #[test]
    fn seeds_parse_clean() {
        for s in SEEDS_LIBERTY {
            let (_, diags) = liberty::read(s.as_bytes(), "s.lib").unwrap();
            assert!(
                diags.iter().all(|d| d.code() != crate::codes::LIB0006),
                "{diags:?}"
            );
        }
        for s in SEEDS_LEF {
            let (_, diags) = lef::read(s.as_bytes(), "s.lef").unwrap();
            assert!(
                diags.iter().all(|d| d.code() != crate::codes::LEF0004
                    && d.code() != crate::codes::LEF0007
                    && d.code() != crate::codes::LEF0008),
                "{diags:?}"
            );
        }
        for s in SEEDS_VERILOG {
            let (n, _) = verilog::read(s.as_bytes(), "s.v").unwrap_or_else(|d| panic!("{d:?}"));
            assert_eq!(n.modules.len(), 1);
        }
        for s in SEEDS_SDC {
            let bit = |name: &str| sdc::PortName::new(name, None);
            let ports = sdc::PortNames {
                inputs: vec![bit("a"), bit("b"), bit("clk")],
                outputs: vec![bit("q")],
            };
            let (cmds, diags) = sdc::read_with(s.as_bytes(), "s.sdc", Some(&ports))
                .unwrap_or_else(|d| panic!("{d:?}"));
            if s.contains("sizeof_collection") {
                // `extra_i` is no port, so the `if` takes `a`: one `set_input_delay` on it.
                assert_eq!(cmds.len(), 1);
                let sc_db::constraints::Cmd::SetIoDelay { ports, .. } = &cmds[0].cmd else {
                    panic!("{:?}", cmds[0].cmd);
                };
                let sc_db::constraints::ObjSpec::Query(q) = &ports[0] else {
                    panic!("{ports:?}");
                };
                assert_eq!(q.patterns, ["a"]);
            } else {
                assert!(cmds.len() > 10);
            }
            assert!(
                diags
                    .iter()
                    .all(|d| d.severity() == sc_api::diag::Severity::Note
                        || d.code() == crate::codes::SDC0015),
                "{diags:?}"
            );
        }
    }

    #[test]
    fn def_seeds_parse_clean() {
        for s in SEEDS_DEF {
            let (_, diags) = def_reader::read(s.as_bytes(), "s.def").unwrap();
            assert!(
                diags.iter().all(|d| d.code() != crate::codes::DEF0004
                    && d.code() != crate::codes::DEF0008
                    && d.code() != crate::codes::DEF0009),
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

    /// Checks that some DEF seed has every Supported keyword row as a whole token. A row
    /// whose name starts with a lowercase letter names a grammar slot, not a keyword, and is
    /// skipped.
    fn assert_def_covered(table: &[Construct], seeds: &[&str]) {
        let tokens: std::collections::HashSet<&str> = seeds
            .iter()
            .flat_map(|s| s.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '&')))
            .collect();
        for c in table.iter().filter(|c| {
            c.support == Support::Supported && !c.name.starts_with(|n: char| n.is_lowercase())
        }) {
            assert!(
                tokens.contains(c.name),
                "no seed uses {} {}",
                c.context,
                c.name
            );
        }
    }

    /// The part of `line` that belongs to `ctx`: for a query, `expr` or `list`, its bracket; for
    /// a command, the line without its brackets.
    fn segments(line: &str, ctx: &str) -> Vec<String> {
        let query = ctx.starts_with("get_")
            || ctx.starts_with("all_")
            || ["expr", "list", "add_to_collection", "sizeof_collection"].contains(&ctx);
        if query {
            let mut out = Vec::new();
            let mut rest = line;
            while let Some(i) = rest.find(&format!("[{ctx}")) {
                let tail = &rest[i..];
                let end = tail.find(']').unwrap_or(tail.len());
                out.push(tail[..end].to_owned());
                rest = &tail[end..];
            }
            out
        } else if line.split_whitespace().next() == Some(ctx) {
            let mut text = String::new();
            let mut depth = 0;
            for ch in line.chars() {
                match ch {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    _ if depth == 0 => text.push(ch),
                    _ => {}
                }
            }
            vec![text]
        } else {
            Vec::new()
        }
    }

    /// As [`assert_covered`], but contexts count: an option row is covered when a seed uses the
    /// option on its own command or query, and a positional argument row (`<command> argument`)
    /// when a seed uses the command, because the argument has no spelling of its own.
    fn assert_sdc_covered() {
        for c in sdc::constructs::CONSTRUCTS
            .iter()
            .filter(|c| c.support == Support::Supported)
        {
            let covered = SEEDS_SDC.iter().flat_map(|s| s.lines()).any(|line| {
                if let Some(cmd) = c.context.strip_suffix(" argument") {
                    !segments(line, cmd).is_empty()
                } else if c.context == "top" {
                    // Queries appear inside brackets, commands at the start of a line.
                    !segments(line, c.name).is_empty() || line.contains(&format!("[{}", c.name))
                } else {
                    segments(line, c.context)
                        .iter()
                        .any(|seg| seg.split_whitespace().any(|w| w == c.name))
                }
            });
            assert!(covered, "no seed uses {} {}", c.context, c.name);
        }
    }

    #[test]
    fn seeds_cover_supported_constructs() {
        assert_covered(liberty::constructs::CONSTRUCTS, SEEDS_LIBERTY);
        assert_covered(lef::constructs::CONSTRUCTS, SEEDS_LEF);
        let code = strip_comments(&SEEDS_VERILOG.join("\n"));
        for c in verilog::CONSTRUCTS
            .iter()
            .filter(|c| c.support == Support::Supported)
        {
            let probe = probe(c.name);
            let text = if matches!(c.name, "line_comment" | "block_comment") {
                SEEDS_VERILOG.join("\n")
            } else {
                code.clone()
            };
            assert!(
                contains_whole(&text, probe),
                "no seed uses {} {}",
                c.context,
                c.name
            );
        }
        assert_sdc_covered();
        assert_def_covered(def_reader::constructs::CONSTRUCTS, SEEDS_DEF);
    }

    /// `text` without `//` and `/* */` comments.
    fn strip_comments(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(i) = rest.find('/') {
            out.push_str(&rest[..i]);
            let tail = &rest[i..];
            rest = if tail.starts_with("//") {
                tail.find('\n').map_or("", |n| &tail[n..])
            } else if tail.starts_with("/*") {
                tail.find("*/").map_or("", |n| &tail[n + 2..])
            } else {
                out.push('/');
                &tail[1..]
            };
        }
        out + rest
    }

    /// True when `probe` occurs in `text` and is not part of a longer name.
    fn contains_whole(text: &str, probe: &str) -> bool {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        text.match_indices(probe).any(|(i, _)| {
            let before = text[..i].chars().next_back();
            let after = text[i + probe.len()..].chars().next();
            let starts = probe.chars().next().is_some_and(|c| word(Some(c)));
            let ends = probe.chars().next_back().is_some_and(|c| word(Some(c)));
            (!starts || !word(before)) && (!ends || !word(after))
        })
    }

    /// The text that shows a syntax row of the Verilog table in a seed. Keywords and
    /// directives are their own text.
    fn probe(name: &'static str) -> &'static str {
        match name {
            "escaped_identifier" => "\\a[0] ",
            "line_comment" => "// ",
            "block_comment" => "/* ",
            "sized_literal" => "2'b01",
            "unsized_literal" => "[W-1:0]",
            "bit_select" => "a[0]",
            "part_select" => "a[3:2]",
            "concatenation" => ".A({",
            "replication" => "{2{",
            "named_connection" => "(.A(",
            "ordered_connection" => "u3 (a, y)",
            "ansi_port_list" => "m1 (input",
            "non_ansi_port_list" => "m2 (a,",
            "implicit_net" => "implicit_n",
            "empty_named_connection" => ".Z()",
            "net_decl_assignment" => "wire w = b",
            "typed_parameter" => "parameter integer T = 2",
            other => other,
        }
    }
}
