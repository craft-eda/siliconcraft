# Step 2: the floorplan and the power grid, on the checkpoint of synth.tcl.
#
#   siliconcraft run floorplan.tcl --run-dir out/floorplan
source steps.tcl
source design.tcl

checkpoint.load out/synth/checkpoints/synth.sckpt
floorplan $utilisation
checkpoint.save floorplan
