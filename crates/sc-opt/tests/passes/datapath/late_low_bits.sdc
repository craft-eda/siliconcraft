set_units -time ps -capacitance fF
create_clock -name clk -period 400
set_input_delay 0 -clock clk [get_ports {a* b*}]
set_input_delay 900 -clock clk [get_ports {a[0] a[1] a[2] a[3] b[0] b[1] b[2] b[3]}]
set_output_delay 0 -clock clk [get_ports {y*}]
set_load 2 [get_ports {y*}]
