# RUN: word(lower),bit(datapath{force=["top.add0=ripple","top.add1=sklansky","top.add2=kogge_stone"]})
# SDC: tight.sdc
sc.word 1
module "top" {
  %0 = input "a0" : i5
  %1 = input "b0" : i5
  %2 = input "a1" : i5
  %3 = input "b1" : i5
  %4 = input "a2" : i5
  %5 = input "b2" : i5
  %6 = add %0, %1 : i5
  %7 = sub %2, %3 : i5
  %8 = neg %4 : i5
  output "y0" %6
  output "y1" %7
  output "y2" %8
}
# CHECK: dp_region #0 "top.add0"
# CHECK: dp_region #1 "top.add1"
# CHECK: dp_region #2 "top.add2"
# CHECK: // region top.add0 width 5 forced: brent_kung -> ripple
# CHECK: // region top.add1 width 5 forced: brent_kung -> sklansky
# CHECK: // region top.add2 width 5 forced: brent_kung -> kogge_stone
