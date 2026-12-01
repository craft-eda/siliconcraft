# RUN: word(lower),bit(datapath{force=["top.add0=ripple","top.add1=kogge_stone"]})
# SDC: tight.sdc
sc.word 1
module "top" {
  %0 = input "a" : i6
  %1 = input "b" : i6
  %2 = input "b2" : i6
  %3 = add %0, %1 : i6
  %4 = add %3, %2 : i6
  output "y0" %3
  output "y1" %4
}
# CHECK: dp_region #0 "top.add0"
# CHECK: dp_region #1 "top.add1"
# CHECK: // region top.add0 width 6 forced: brent_kung -> ripple
# CHECK: // region top.add1 width 6 forced: brent_kung -> kogge_stone
