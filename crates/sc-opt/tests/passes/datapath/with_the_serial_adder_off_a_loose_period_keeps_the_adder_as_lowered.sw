# RUN: word(lower),bit(datapath{serial=false})
# SDC: loose.sdc
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // region top.add0 width 16 kept: brent_kung -> brent_kung
# CHECK-NOT: OPT0289
# CHECK-NOT: OPT0290
