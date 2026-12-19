# Ibex prefetch proof wrapper as Word IR text (`out/prefetch_inv_top.sw`) for `cargo xtask word-inv`.
# Run it in a folder that holds the pinned Ibex source and the patched copies:
#   ln -s "$(nix build .#ibex-src --no-link --print-out-paths)" SC_IBEX
#   mkdir -p gen/rtl && cp SC_IBEX/rtl/ibex_fetch_fifo.sv SC_IBEX/rtl/ibex_prefetch_buffer.sv gen/rtl/
#   chmod u+w gen/rtl/* && patch -p1 -d gen < <path>/crates/sc-word-inv/flows/ibex-probes.patch
#   cp <path>/crates/sc-word-inv/flows/prefetch_inv_top.sv gen/
#   SC_WORKERS=$(nix build .#sc-workers --no-link --print-out-paths)/workers.json \
#     siliconcraft run <path>/crates/sc-word-inv/flows/ibex_prefetch_inv.tcl --run-dir out/run
# The patch adds output ports `probe_*` to two Ibex modules (the state that a property reads; a
# hierarchical reference is not supported by the frontend) and changes nothing else.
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
foreach m {ibex_fetch_fifo ibex_prefetch_buffer} { lappend sources gen/rtl/$m.sv }
lappend sources gen/prefetch_inv_top.sv
read -sources $sources -headers $headers \
    -include_dirs {SC_IBEX/vendor/lowrisc_ip/ip/prim/rtl SC_IBEX/vendor/lowrisc_ip/dv/sv/dv_utils} \
    -defines SYNTHESIS -compilation_unit single -label rtl
elaborate -top prefetch_inv_top -label elaborate
io.write_word -out out/prefetch_inv_top.sw -label word
