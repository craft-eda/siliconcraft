# Constraints of small.v: one clock of 1 ns, input and output delays, loads and input slews.
set_units -time ps -capacitance fF
create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]
set_clock_uncertainty 25 [get_clocks clk]
set_clock_latency 40 [get_pins u_f3/CLK]
set_input_delay 150 -clock clk [get_ports {a b}]
set_input_delay 300 -clock clk -clock_fall [get_ports c]
set_input_transition 40 [get_ports {a b c}]
set_output_delay 200 -clock clk [get_ports {y z}]
set_load 12 [get_ports {y z}]
