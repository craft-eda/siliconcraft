set_units -time ps -capacitance fF
create_clock -name clk -period 5000
set_input_delay 0 -clock clk [get_ports {a*}]
set_input_delay 5250 -clock clk [get_ports {late}]
set_output_delay 0 -clock clk [get_ports {y*}]
set_load 2 [get_ports {y*}]
