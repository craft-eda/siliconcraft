# Ibex core (phase-1 configuration of the refinement proof) as Word IR text and as Lean 4.
# A script reads files under the folder it runs in, so link the pinned source there first:
#   ln -s "$(nix build .#ibex-src --no-link --print-out-paths)" SC_IBEX
#   SC_WORKERS=$(nix build .#sc-workers --no-link --print-out-paths)/workers.json \
#     siliconcraft run <path>/ibex_core.tcl --run-dir out/run
# The outputs are out/ibex_core.sw and out/ibex_core.lean in that folder.
set pkgs {
    vendor/lowrisc_ip/ip/prim/rtl/prim_util_pkg.sv
    vendor/lowrisc_ip/ip/prim/rtl/prim_secded_pkg.sv
    vendor/lowrisc_ip/ip/prim/rtl/prim_mubi_pkg.sv
    vendor/lowrisc_ip/ip/prim/rtl/prim_count_pkg.sv
    vendor/lowrisc_ip/ip/prim_generic/rtl/prim_ram_1p_pkg.sv
    rtl/ibex_pkg.sv
    rtl/ibex_cheriot_pkg.sv
    vendor/lowrisc_ip/ip/prim_generic/rtl/prim_buf.sv
    vendor/lowrisc_ip/ip/prim_generic/rtl/prim_flop.sv
    vendor/lowrisc_ip/ip/prim_generic/rtl/prim_and2.sv
    vendor/lowrisc_ip/ip/prim_generic/rtl/prim_clock_mux2.sv
}
set rtl {
    ibex_alu ibex_branch_predict ibex_cheriot_ex ibex_compressed_decoder ibex_controller
    ibex_core ibex_counter ibex_cs_registers ibex_csr ibex_decoder ibex_dummy_instr
    ibex_ex_block ibex_fetch_fifo ibex_icache ibex_id_stage ibex_if_stage
    ibex_load_store_unit ibex_multdiv_fast ibex_multdiv_slow ibex_pmp ibex_prefetch_buffer
    ibex_wb_stage
}
set sources {}
foreach p $pkgs { lappend sources SC_IBEX/$p }
foreach m $rtl { lappend sources SC_IBEX/rtl/$m.sv }
set headers {}
foreach h {
    vendor/lowrisc_ip/dv/sv/dv_utils/dv_fcov_macros.svh
    vendor/lowrisc_ip/ip/prim/rtl/prim_assert.sv
    vendor/lowrisc_ip/ip/prim/rtl/prim_assert_dummy_macros.svh
    vendor/lowrisc_ip/ip/prim/rtl/prim_assert_sec_cm.svh
    vendor/lowrisc_ip/ip/prim/rtl/prim_assert_standard_macros.svh
    vendor/lowrisc_ip/ip/prim/rtl/prim_assert_yosys_macros.svh
    vendor/lowrisc_ip/ip/prim/rtl/prim_flop_macros.sv
    vendor/lowrisc_ip/ip/prim/rtl/prim_util_memload.svh
    vendor/lowrisc_ip/ip/prim/rtl/prim_fifo_assert.svh
    vendor/lowrisc_ip/ip/prim/rtl/prim_secded_inc.svh
} { lappend headers SC_IBEX/$h }

read -sources $sources -headers $headers \
    -include_dirs {SC_IBEX/vendor/lowrisc_ip/ip/prim/rtl SC_IBEX/vendor/lowrisc_ip/dv/sv/dv_utils} \
    -defines SYNTHESIS -compilation_unit single -label rtl

# The phase-1 configuration: RV32I, no M, no B, the smallest compressed set, every
# optional feature off.
elaborate -top ibex_core -label elaborate -parameters {
    BaseIsa=ibex_pkg::BaseIsaRV32I
    RV32E=0
    RV32M=ibex_pkg::RV32MNone
    RV32B=ibex_pkg::RV32BNone
    RV32ZC=ibex_pkg::RV32Zca
    BranchTargetALU=0
    WritebackStage=0
    ICache=0
    ICacheECC=0
    BranchPredictor=0
    DbgTriggerEn=0
    SecureIbex=0
    DummyInstructions=0
    RegFileECC=0
    MemECC=0
    PMPEnable=0
    MHPMCounterNum=0
}
io.write_word -out out/ibex_core.sw -label word
io.write_lean -top ibex_core -out out/ibex_core.lean -label lean
