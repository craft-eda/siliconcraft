# Unmodified Ibex `ibex_prefetch_buffer` as Word IR text (`out/ibex_prefetch_buffer.sw`) for `cargo xtask word-inv`, with the
# monitor `prefetch_mon.sv` (`out/prefetch_mon.sw`, from `prefetch_mon.tcl`).
# Run both in a folder that holds the pinned Ibex source:
#   ln -s "$(nix build .#ibex-src --no-link --print-out-paths)" SC_IBEX
#   cp <path>/crates/sc-word-inv/flows/prefetch_mon.sv .
#   SC_WORKERS=$(nix build .#sc-workers --no-link --print-out-paths)/workers.json \
#     siliconcraft run <path>/crates/sc-word-inv/flows/ibex_prefetch_inv.tcl --run-dir out/run
#   SC_WORKERS=... siliconcraft run <path>/crates/sc-word-inv/flows/ibex_prefetch_mon.tcl --run-dir out/run-mon
# Then (rIC3 from `nix build .#ric3`, see crates/sc-word-inv/AGENTS.md):
#   SC_RIC3=... cargo xtask word-inv --word out/ibex_prefetch_buffer.sw --top ibex_prefetch_buffer --clock clk_i --reset rst_ni \
#     --reset-active-low --monitor out/prefetch_mon.sw --monitor-top prefetch_mon --out out/prefetch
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
set sources {}
foreach m {ibex_fetch_fifo ibex_prefetch_buffer} { lappend sources SC_IBEX/rtl/$m.sv }
read -sources $sources -headers $headers \
    -include_dirs {SC_IBEX/vendor/lowrisc_ip/ip/prim/rtl SC_IBEX/vendor/lowrisc_ip/dv/sv/dv_utils} \
    -defines SYNTHESIS -compilation_unit single -label rtl
elaborate -top ibex_prefetch_buffer -label elaborate
io.write_word -out out/ibex_prefetch_buffer.sw -label word
