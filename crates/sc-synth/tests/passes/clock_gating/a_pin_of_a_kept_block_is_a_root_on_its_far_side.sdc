set_units -time ps -capacitance fF
create_clock -name c -period 10 [get_pins u_leaf/y]
create_clock -name d -period 10 [get_pins u_leaf/x]
