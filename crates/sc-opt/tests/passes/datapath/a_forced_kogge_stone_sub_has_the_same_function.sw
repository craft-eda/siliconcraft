# RUN: word(lower),bit(datapath{force=["top.add0=kogge_stone"]})
# SDC: tight.sdc
sc.word 1
module "top" {
  %0 = input "a" : i7
  %1 = input "b" : i7
  %2 = sub %0, %1 : i7
  output "y" %2
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // region top.add0 width 7 forced: brent_kung -> kogge_stone
