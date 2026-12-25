set_units -time ps -capacitance fF
create_clock -name clk -period 300
set_input_delay 0 -clock clk [get_ports {a* b*}]
set_input_delay 600 -clock clk [get_ports {late*}]
set_output_delay -400 -clock clk [get_ports {y[0]}]
set_output_delay 2000 -clock clk [get_ports {y[1]}]
set_load 2 [get_ports {y*}]
