# RUN: word(lower),bit(datapath{serial_min_gain=0.5})
# SDC: loose.sdc
# MUTATE: datapath.serial_any_gain
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // OPT0289: 0 adder regions are built as serial adders; the slack asked for is 20000.0 ps (0.2 of the longest clock period of 100000.0 ps); 0 regions whose serial adder meets every required time with less slack keep a prefix adder, and 1 whose serial adder saves less than 0.5 of the area
# CHECK: // region top.add0 width 16 kept: brent_kung -> brent_kung
