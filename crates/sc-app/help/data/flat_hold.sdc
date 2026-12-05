# Constraints for crates/sc-io/testdata/verilog/sky130_flat.v with a hold uncertainty that the data paths of the registers miss, so hold repair has endpoints to fix.
set_units -time ns -capacitance pF
create_clock -name clk -period 1 -waveform {0 0.5} [get_ports clk]
set_clock_uncertainty -hold 0.45 [get_clocks clk]
set_input_transition 0.1 [all_inputs]
set_input_delay 0.2 -clock clk [get_ports {d[*]}]
set_output_delay 0.2 -clock clk [get_ports {q[*] y}]
set_load 0.01 [all_outputs]
