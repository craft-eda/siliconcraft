# Step 3: placement, on the checkpoint of floorplan.tcl.
#
#   siliconcraft run place.tcl --run-dir out/place
source steps.tcl
source design.tcl

checkpoint.load out/floorplan/checkpoints/floorplan.sckpt
place
checkpoint.save place
