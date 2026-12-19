# The monitor `prefetch_mon.sv` as Word IR text (`out/prefetch_mon.sw`); see ibex_prefetch_inv.tcl.
read -sources {prefetch_mon.sv} -defines SYNTHESIS -compilation_unit single -label rtl
elaborate -top prefetch_mon -label elaborate
io.write_word -out out/prefetch_mon.sw -label word
