set_units -time ps -capacitance fF
create_clock -name clk -period 400
set_input_delay 0 -clock clk [get_ports {a1* b1*}]
set_input_delay 900 -clock clk [get_ports {a0[0] a0[1] a0[2] a0[3] b0[0] b0[1] b0[2] b0[3]}]
set_output_delay 0 -clock clk [get_ports {y0* y1*}]
set_load 2 [get_ports {y0* y1*}]
set_false_path -through [get_pins u0/*/*]
