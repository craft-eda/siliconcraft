# Step 3: placement, on the checkpoint of floorplan.tcl.
#
#   siliconcraft run place.tcl --run-dir out/place \
#     --set place.global.target_density=0.6 --set place.routability.enabled=true
source steps.tcl

checkpoint.load out/floorplan/checkpoints/floorplan.sckpt
place
checkpoint.save place
