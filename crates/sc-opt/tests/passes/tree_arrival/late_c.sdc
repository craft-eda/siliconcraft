set_units -time ps -capacitance fF
create_clock -name clk -period 20000
set_input_delay 0 -clock clk [get_ports {a* b*}]
set_input_delay 3000 -clock clk [get_ports {c*}]
set_output_delay 0 -clock clk [get_ports {y*}]
set_load 2 [get_ports {y*}]
