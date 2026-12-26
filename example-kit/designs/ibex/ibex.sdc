# The constraints of ibex.minimal on sky130 HD: the constraints of the rtl-bench suite
# (designs/ibex/constraints/minimal.asap7.sdc) in ns, with the clock period of 13 ns of the sky130
# runs of the suite in the SiliconCraft benchmarks, and the input and output delays at a tenth of
# the period, as in the suite. Written for the example kit.
create_clock -name clk -period 13 [get_ports clk_i]

set_input_delay 1.3 -clock clk [get_ports {
  inputs_i
  irq_software_i
  irq_timer_i
  irq_external_i
  irq_fast_i
  irq_nm_i
  debug_req_i
  fetch_enable_i
}]
set_output_delay 1.3 -clock clk [all_outputs]

set_case_analysis 0 [get_ports test_en_i]
set_false_path -from [get_ports {
  rst_ni
  ram_cfg_icache_tag_i
  ram_cfg_icache_data_i
  hart_id_i
  boot_addr_i
  scramble_key_valid_i
  scramble_key_i
  scramble_nonce_i
  mcounteren_writable_i
  scan_rst_ni
}]
