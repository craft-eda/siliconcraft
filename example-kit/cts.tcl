# Step 4: the clock trees, on the checkpoint of place.tcl.
#
#   siliconcraft run cts.tcl --run-dir out/cts --set 'cts.cells=["sky130_fd_sc_hd__clkbuf_4","sky130_fd_sc_hd__clkbuf_8"]'
source steps.tcl

checkpoint.load out/place/checkpoints/place.sckpt
clock_tree
checkpoint.save cts
