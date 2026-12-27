set_units -time ps -capacitance fF
create_clock -name clk -period 1850 [get_ports clk]
set_input_delay 0 -clock clk [get_ports {a* b*}]
set_output_delay 0 -clock clk [all_outputs]
set_load 2 [all_outputs]
