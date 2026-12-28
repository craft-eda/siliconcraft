set_units -time ps -capacitance fF
create_clock -name c -period 10 [get_pins u_a/SUM]
#@mode fast
create_clock -name d -period 5 [get_pins u_b/SUM]
