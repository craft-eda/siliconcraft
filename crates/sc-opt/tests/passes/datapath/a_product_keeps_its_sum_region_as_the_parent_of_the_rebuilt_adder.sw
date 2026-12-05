# RUN: word(lower),bit(datapath{force=["top.add0=sklansky"]})
# SDC: tight.sdc
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = macc add %0 mul %1, add %2 : i4
  output "y" %3
}
# CHECK: dp_region #0 "top.sum0"
# CHECK: dp_region #1 "top.add0"
# CHECK: // region top.add0 width 4 forced: brent_kung -> sklansky
# CHECK: // record top.sum0 Sum parent - addends 2
# CHECK: // record top.add0 Add parent top.sum0 addends 0
