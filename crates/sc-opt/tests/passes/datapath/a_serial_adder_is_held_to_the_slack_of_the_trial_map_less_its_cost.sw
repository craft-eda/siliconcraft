# RUN: word(lower),bit(datapath)
# SDC: period_7900.sdc
# MUTATE: datapath.serial_judge_no_margin
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  %3 = add %2, %0 : i16
  output "y" %3
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // OPT0289: 1 adder regions are built as serial adders (the least slack one keeps is 1657.4 ps); the slack asked for is 1580.0 ps (0.2 of the longest clock period of 7900.0 ps); 1 regions whose serial adder meets every required time with less slack keep a prefix adder, and 0 whose serial adder saves less than 0.1 of the area
# CHECK: // region top.add0 width 16 kept: brent_kung -> brent_kung
# CHECK: // region top.add1 width 16 chosen: brent_kung -> ripple
