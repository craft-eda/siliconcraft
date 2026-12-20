# Every supported command and option of the SDC reader.
set sdc_version 2.2
set period 10
set in_ports [get_ports {din[*]}]

current_design top
set_units -time ns -capacitance pF -resistance kOhm -voltage V -current mA -power mW

create_clock -name clk -period $period -waveform {0 5} -add [get_ports clk]
create_clock -name vclk -period [expr {$period * 2}]
create_generated_clock -name clk_div -source [get_ports clk] -master_clock [get_clocks clk] -divide_by 2 -invert -add [get_pins div/Q]
create_generated_clock -name clk_mul -source [get_ports clk] -multiply_by 2 [get_pins pll/OUT]
create_generated_clock -name clk_edges -source [get_ports clk] -edges {1 3 5} [get_pins gen/OUT]

set_clock_latency -source -rise -min -early -clock [get_clocks clk] 0.3 [get_ports clk]
set_clock_latency -fall -max -late 0.5 [get_ports clk]
set_clock_transition -rise -max 0.15 [get_clocks clk]
set_clock_transition -fall -min 0.05 [get_clocks clk]
set_clock_uncertainty -setup 0.2 [get_clocks clk]
set_clock_uncertainty -hold -from [get_clocks clk] -to [get_clocks vclk] 0.1
set_clock_uncertainty -rise_from [get_clocks clk] -rise_to [get_clocks clk_div] 0.1
set_clock_uncertainty -fall_from [get_clocks clk] -fall_to [get_clocks clk_div] 0.1

set_clock_groups -name g1 -asynchronous -allow_paths -group [get_clocks clk] -group [get_clocks vclk]
set_clock_groups -logically_exclusive -group clk_div -group clk_mul
set_clock_groups -physically_exclusive -group clk_edges -group clk_mul

set_input_delay -clock [get_clocks clk] -clock_fall -add_delay -min -rise 1.0 $in_ports
set_input_delay -clock vclk -max -fall 2.0 [all_inputs]
set_output_delay -clock [get_clocks clk] -clock_fall -add_delay -max -rise 1.5 [all_outputs]
set_output_delay -clock vclk -min -fall 0.5 [get_ports dout]
set_input_delay -clock [get_clocks clk] -add_delay -source_latency_included -network_latency_included 0.4 [get_ports en]
set_input_delay -clock [get_clocks clk] -add_delay -reference_pin [get_pins reg/CK] 0.4 [get_ports sel]
set_output_delay -clock [get_clocks clk] -add_delay -source_latency_included -network_latency_included 0.4 [get_ports dout]
set_output_delay -clock [get_clocks clk] -add_delay -reference_pin [get_pins reg/CK] 0.4 [get_ports dout2]

set_load -min 0.1 [get_ports dout]
set_load -max -pin_load 0.2 [get_ports dout]
set_load -wire_load 0.05 [get_nets n1]
set_driving_cell -lib_cell BUF_X2 -library lib -pin Z -from_pin A -rise -min -input_transition_rise 0.1 -input_transition_fall 0.2 [get_ports din*]
set_driving_cell -lib_cell BUF_X4 -fall -max [get_ports rst]
set_input_transition -rise -min 0.1 [get_ports din*]
set_input_transition -fall -max 0.2 [get_ports din*]
set_ideal_network -no_propagate [get_ports rst]
set_ideal_network [get_pins u1/A]
set_propagated_clock [get_clocks clk]
set_max_transition 0.5 [current_design]
set_max_transition -clock_path -rise 0.2 [get_clocks clk]
set_max_transition -data_path -fall 0.3 [get_ports din]
set_max_capacitance 0.4 [get_ports dout]
set_max_capacitance -clock_path 0.3 [get_clocks clk]
set_max_capacitance -data_path 0.2 [current_design]
set_max_fanout 8 [current_design]

set_false_path -setup -from [get_clocks clk] -through [get_pins u1/A] -through [get_pins u2/A] -to [get_clocks vclk]
set_false_path -hold -rise_to [get_ports dout]
set_false_path -fall_to [get_ports dout]
set_multicycle_path 2 -setup -start -from [get_clocks clk] -to [get_clocks clk_div]
set_multicycle_path 1 -hold -end -rise_to [get_pins r/D]
set_multicycle_path 3 -fall_to [get_pins r/D]
set_multicycle_path 2 -from [get_clocks clk] -through [get_pins u1/A] -to [get_clocks clk_div]
set_max_delay 4.5 -from [all_inputs] -to [all_outputs]
set_max_delay 3 -rise_to [get_ports dout]
set_max_delay 3 -fall_to [get_ports dout]
set_max_delay 6 -from [all_inputs] -through [get_pins u1/A] -to [all_outputs]

set_case_analysis 0 [get_ports test_mode]
set_false_path -rise_through [get_pins u1/A] -fall_through [get_pins u2/A] -to [get_ports dout]
set_multicycle_path 2 -rise_through [get_pins u1/A] -fall_through [get_pins u2/A] -to [get_pins r/D]
set_max_delay 5 -from [all_inputs] -rise_through [get_pins u1/A] -fall_through [get_pins u2/A]
set_sense -type clock -negative -clock_leaf -clocks [get_clocks clk] [get_pins u1/Y]
set_sense -type data -positive [get_pins u2/Y]
set_sense -stop_propagation [get_pins u3/Y]
set_sense -stop_propagation -clocks [get_clocks clk] [get_pins u4/Y]
set_disable_clock_gating_check [get_cells u5]
set_dont_touch [get_cells u5]
