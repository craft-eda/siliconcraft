# Step 4: the clock trees, on the checkpoint of place.tcl.
#
#   siliconcraft run cts.tcl --run-dir out/cts
source steps.tcl

checkpoint.load out/place/checkpoints/place.sckpt
clock_tree
checkpoint.save cts
