# RUN: word(lower),bit(datapath{exclude=["top.add0"]})
# SDC: tight.sdc
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // region top.add0 width 16 excluded: brent_kung -> brent_kung
