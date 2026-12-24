set_units -time ps -capacitance fF
create_clock -name clk -period 100000
set_input_delay 0 -clock clk [all_inputs]
set_output_delay 0 -clock clk [all_outputs]
set_load 2 [all_outputs]
