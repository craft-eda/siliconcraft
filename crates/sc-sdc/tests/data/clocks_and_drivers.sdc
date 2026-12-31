# Constraints of a small two-clock block, written for the round-trip test of the SDC writer
# (tests/it/sdc_write.rs). Units: ns, pF. The constructs are the ones of constraint files of
# real designs: Tcl variables, asynchronous clock groups and driving cells on input lists.
set src_period 2.4
set dst_period 3
set src_io_delay 0.48
set dst_io_delay 0.6

create_clock -name src_clk -period $src_period [get_ports src_clk_i]
create_clock -name dst_clk -period $dst_period [get_ports dst_clk_i]
set_clock_groups -asynchronous -group [get_clocks src_clk] -group [get_clocks dst_clk]

set src_inputs [get_ports {src_data_i[*] src_valid_i}]
set dst_inputs [get_ports {dst_ready_i}]
set_input_delay -clock src_clk $src_io_delay $src_inputs
set_input_delay -clock dst_clk $dst_io_delay $dst_inputs
set_output_delay -clock src_clk $src_io_delay [get_ports {src_ready_o}]
set_output_delay -clock dst_clk $dst_io_delay [get_ports {dst_data_o[*] dst_valid_o}]
set_driving_cell -lib_cell buf_2 -pin X $src_inputs
set_driving_cell -lib_cell buf_2 -pin X $dst_inputs
set_load 0.01 [all_outputs]
