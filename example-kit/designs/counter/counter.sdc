# The clock of the counter: 10 ns (100 MHz). Inputs arrive and outputs are taken at a fifth of
# the period.
create_clock -name clk -period 10 [get_ports clk]
set_input_delay 2 -clock clk [get_ports {en rst_n}]
set_output_delay 2 -clock clk [all_outputs]
