# RTL to routed layout of an 8-bit counter, the first try of the kit:
#
#   siliconcraft run counter.tcl --set 'cts.cells=["sky130_fd_sc_hd__clkbuf_4","sky130_fd_sc_hd__clkbuf_8"]'
#
# It writes out/counter.v and out/counter.def, and the run directory with the record of every
# step.
source library.tcl
source steps.tcl

load_library tt
read -sources designs/counter/counter.sv -compilation_unit single
elaborate -top counter
io.read_sdc -files designs/counter/counter.sdc -label constraints
synthesize -buffering logical
synth.check

floorplan 0.3
place
clock_tree
route
reports counter
checkpoint.save counter
