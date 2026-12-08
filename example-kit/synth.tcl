# Step 1 of the design, one script per step: synthesis.
#
#   siliconcraft run synth.tcl --run-dir out/synth
#
# It saves the checkpoint out/synth/checkpoints/synth.sckpt, which floorplan.tcl loads.
source library.tcl
source design.tcl

load_library tt
read_design
synthesize -buffering logical
checkpoint.save synth
