# SDC of the pinned gate-level design `ibex-small` (Ibex `small` configuration, `ibex_top`,
# synthesised by `cargo xtask bench ref-synth --design ibex-small`). Units: ns, pF.
#
# One clock of 17.5 ns. The input and output delays are 20 % of the period (3.5 ns). The inputs are
# driven by `sky130_fd_sc_hd__buf_2` and the outputs load 10 fF, the values of the constraint
# file of the synthesis script (`bench/reference/synth.toml`). The asynchronous resets `rst_ni`
# and `scan_rst_ni` have no input delay. `siliconcraft` does not time recovery and removal checks yet
# (#123), so a reset path would be timed by OpenSTA only, and the unbuffered reset net would
# be the worst path of the report. With no input delay neither tool times a path from them.
set period 17.5
set io_delay 3.5

create_clock -name clk -period $period [get_ports clk_i]

set data_inputs [get_ports {test_en_i ram_cfg_icache_tag_i[*] ram_cfg_icache_data_i[*] cheriot_enable_i[*] hart_id_i[*] boot_addr_i[*] trvk_heap_base_addr_i[*] instr_gnt_i instr_rvalid_i instr_rdata_i[*] instr_rdata_intg_i[*] instr_err_i data_gnt_i data_rvalid_i data_rdata_i[*] data_rdata_intg_i[*] data_tag_i data_err_i trvk_revbm_gnt_i trvk_revbm_rvalid_i trvk_revbm_rdata_i[*] trvk_revbm_rdata_intg_i[*] trvk_revbm_err_i irq_software_i irq_timer_i irq_external_i irq_fast_i[*] irq_nm_i scramble_key_valid_i scramble_key_i[*] scramble_nonce_i[*] debug_req_i fetch_enable_i[*] mcounteren_writable_i[*]}]

set_input_delay -clock clk $io_delay $data_inputs
set_output_delay -clock clk $io_delay [all_outputs]
set_driving_cell -lib_cell sky130_fd_sc_hd__buf_2 -pin X $data_inputs
set_load 0.01 [all_outputs]
