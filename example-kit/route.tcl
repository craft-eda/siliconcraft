# Step 5: routing and the reports, on the checkpoint of cts.tcl.
#
#   siliconcraft run route.tcl --run-dir out/route
source steps.tcl
source design.tcl

checkpoint.load out/cts/checkpoints/cts.sckpt
route
reports $name
checkpoint.save route
