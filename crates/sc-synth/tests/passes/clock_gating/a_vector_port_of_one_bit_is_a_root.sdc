set_units -time ps -capacitance fF
create_clock -name c -period 10 [get_ports {clk_i[0]}]
