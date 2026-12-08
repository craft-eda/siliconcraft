# RTL to routed layout and reports of the design of the kit, in one script:
#
#   siliconcraft run flow.tcl --set 'cts.cells=["sky130_fd_sc_hd__clkbuf_4","sky130_fd_sc_hd__clkbuf_8"]' \
#     --set place.global.target_density=0.6 --set place.routability.enabled=true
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
