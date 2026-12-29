# RUN: word(lower),bit(datapath)
# SDC: period_13000.sdc
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  %3 = add %2, %0 : i16
  output "y" %3
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // OPT0289: 2 adder regions are built as serial adders
# CHECK: // region top.add0 width 16 chosen: brent_kung -> ripple
# CHECK: // region top.add1 width 16 chosen: brent_kung -> ripple
