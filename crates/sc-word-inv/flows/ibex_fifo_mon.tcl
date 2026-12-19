# The monitor `fifo_mon.sv` as Word IR text (`out/fifo_mon.sw`); see ibex_fifo_inv.tcl.
read -sources {fifo_mon.sv} -defines SYNTHESIS -compilation_unit single -label rtl
elaborate -top fifo_mon -label elaborate
io.write_word -out out/fifo_mon.sw -label word
