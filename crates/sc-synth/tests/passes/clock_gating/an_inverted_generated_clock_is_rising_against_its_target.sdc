set_units -time ps -capacitance fF
create_clock -name c -period 10 [get_ports clk]
create_generated_clock -name g -source [get_ports clk] -divide_by 1 -invert [get_pins u_inv/Y]
