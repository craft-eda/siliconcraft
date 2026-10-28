# SDC of the pinned gate-level design `cdc-fifo-gray` (`cdc_fifo_gray` of pulp-platform/common_cells
# v1.40.0 with 8 bit data and 8 entries, synthesised by
# `cargo xtask bench ref-synth --design cdc-fifo-gray`). Units: ns, pF.
#
# Two asynchronous clocks: `src_clk` of 2.4 ns (417 MHz) and `dst_clk` of 3 ns (333 MHz). The
# gray coded pointers and the FIFO data cross between them, so the clocks are in separate
# asynchronous groups and no path between them is timed. The input and output delays are 20 %
# of the period of the clock of their domain (0.48 ns and 0.6 ns). The inputs are driven by
# `sky130_fd_sc_hd__buf_2` and the outputs load 10 fF, the values of the constraint file of the
# synthesis script (`bench/reference/synth.toml`). The asynchronous resets have no input delay.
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
set_driving_cell -lib_cell sky130_fd_sc_hd__buf_2 -pin X $src_inputs
set_driving_cell -lib_cell sky130_fd_sc_hd__buf_2 -pin X $dst_inputs
set_load 0.01 [all_outputs]
