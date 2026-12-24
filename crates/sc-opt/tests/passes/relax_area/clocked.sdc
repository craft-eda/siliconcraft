set_units -time ps -capacitance fF
create_clock -name clk -period 100000 [get_ports clk]
set_output_delay 0 -clock clk [get_ports q*]
set_load 2 [get_ports q*]
