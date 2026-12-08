# RTL to routed layout and reports of the design of the kit, in one script:
#
#   siliconcraft run flow.tcl
#
# synth.tcl, floorplan.tcl, place.tcl, cts.tcl and route.tcl run the same steps one script at a
# time, each from the checkpoint of the one before.
source library.tcl
source steps.tcl
source design.tcl

load_library tt
read_design
synthesize -buffering logical
floorplan $utilisation
place
clock_tree
route
reports $name
checkpoint.save $name
