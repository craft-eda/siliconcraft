# Constraints for the RTL trace rtl.vcd, which has a clock period of 10 ns.
set_units -time ns -capacitance pF
create_clock -name clk -period 10 -waveform {0 5} [get_ports clk]
set_input_transition 0.1 [all_inputs]
set_input_delay 0.2 -clock clk [get_ports {d[*]}]
set_output_delay 0.2 -clock clk [get_ports {q[*] y}]
set_load 0.01 [all_outputs]
