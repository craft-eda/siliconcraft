# RUN: word(lower),bit(datapath)
# SDC: period_8000.sdc
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // OPT0289: 1 adder regions are built as serial adders (the least slack one keeps is 2354.5 ps); the slack asked for is 1600.0 ps
# CHECK: // region top.add0 width 16 chosen: brent_kung -> ripple
