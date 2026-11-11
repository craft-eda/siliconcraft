# Constraints for crates/sc-io/testdata/verilog/sky130_flat.v with a period that the placement misses, so timing-driven placement has slack to work on.
set_units -time ns -capacitance pF
create_clock -name clk -period 0.4 -waveform {0 0.2} [get_ports clk]
set_input_transition 0.1 [all_inputs]
set_input_delay 0.2 -clock clk [get_ports {d[*]}]
set_output_delay 0.2 -clock clk [get_ports {q[*] y}]
set_load 0.01 [all_outputs]
